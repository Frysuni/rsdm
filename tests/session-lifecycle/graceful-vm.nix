{ pkgs, rsdm, name, script, packages ? [], extraConfig ? {}, extraSwayConfig ? "xwayland disable" }:

let
  controller = import ./controller.nix { inherit pkgs; };
in pkgs.testers.runNixOSTest {
  inherit name;
  globalTimeout = 120;
  nodes.machine = { ... }: {
    imports = [ extraConfig ];
    virtualisation.memorySize = 2048;
    virtualisation.cores = 2;
    security.polkit.enable = true;
    users.users.alice = { isNormalUser = true; uid = 1000; group = "alice"; };
    users.groups.alice = {};
    services.getty.autologinUser = "alice";
    environment.systemPackages = [ rsdm pkgs.sway ] ++ packages;
    environment.etc."rsdm.toml".text = "";
    environment.etc."rsdm-test-sway.conf".text = ''
      ${extraSwayConfig}
      exec ${rsdm}/bin/rsdm session finalize
    '';
    environment.variables = { WLR_BACKENDS = "headless"; WLR_RENDERER = "pixman"; };
    programs.bash.loginShellInit = ''
      if [ "$(tty)" = /dev/tty1 ] && [ -z "''${RSDM_SESSION_GENERATION:-}" ]; then
        ${rsdm}/bin/rsdm session start -- ${pkgs.sway}/bin/sway -c /etc/rsdm-test-sway.conf > /tmp/rsdm-sway.log 2>&1
      fi
    '';
  };
  testScript = ''
    import shlex
    import tomllib

    start_all()
    machine.wait_for_unit("multi-user.target")
    user = "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus "
    session = "${controller} published alice "
    try:
        machine.wait_until_succeeds(session + "rsdm session status | grep '^managed: running '", timeout=60)
    except Exception:
        print(machine.succeed("cat /tmp/rsdm-sway.log; journalctl --no-pager -n 100"))
        raise
    values = dict(line.split("=", 1) for line in machine.succeed(user + "systemctl --user show-environment").splitlines())
    runtime = "/run/user/1000/"
    directory = runtime + "rsdm/sessions/" + values["RSDM_SESSION_GENERATION"]
    session += "WAYLAND_DISPLAY=" + shlex.quote(values["WAYLAND_DISPLAY"]) + " GSK_RENDERER=cairo "
    socket = "SWAYSOCK=" + shlex.quote(values["SWAYSOCK"]) + " "

    def result_for(app):
        path = directory + "/results/" + app["unit"] + ".toml"
        machine.wait_for_file(path)
        return tomllib.loads(machine.succeed("cat " + shlex.quote(path)))

    ${script}
  '';
}
