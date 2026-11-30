{ pkgs, rsdm }:

let
  controller = import ./controller.nix { inherit pkgs; };
  app = import ./window-app.nix { inherit pkgs; backend = "x11"; };
in pkgs.testers.runNixOSTest {
  name = "rsdm-session-xwayland-close";
  globalTimeout = 120;
  nodes.machine = { ... }: {
    virtualisation.memorySize = 2048;
    virtualisation.cores = 2;
    virtualisation.qemu.options = [ "-vga none -device virtio-gpu-pci" ];
    hardware.graphics.enable = true;
    security.polkit.enable = true;
    users.users.alice = { isNormalUser = true; uid = 1000; group = "alice"; };
    users.groups.alice = {};
    services.getty.autologinUser = "alice";
    systemd.packages = [ pkgs.niri ];
    environment.systemPackages = [ rsdm pkgs.niri pkgs.xprop pkgs.xwayland-satellite ];
    environment.variables.LIBGL_ALWAYS_SOFTWARE = "1";
    environment.etc."rsdm.toml".text = "";
    environment.etc."xdg/niri/config.kdl".text = ''
      animations { off; }
      xwayland-satellite {
        path "${pkgs.xwayland-satellite}/bin/xwayland-satellite"
      }
    '';
    programs.bash.loginShellInit = ''
      if [ "$(tty)" = /dev/tty1 ] && [ -z "''${RSDM_SESSION_GENERATION:-}" ]; then
        ${rsdm}/bin/rsdm session start -- ${pkgs.niri}/bin/niri-session > /tmp/rsdm-xwayland.log 2>&1
      fi
    '';
  };
  testScript = ''
    import json
    import shlex
    import tomllib

    start_all()
    machine.wait_for_unit("multi-user.target")
    user = "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus "
    session = "${controller} published alice "
    try:
        machine.wait_until_succeeds(session + "rsdm session status | grep '^niri: running '", timeout=60)
    except Exception:
        print(machine.succeed("cat /tmp/rsdm-xwayland.log; journalctl --no-pager -n 100"))
        raise

    environment = dict(line.split("=", 1) for line in machine.succeed(user + "systemctl --user show-environment").splitlines())
    runtime = "/run/user/1000/"
    directory = runtime + "rsdm/sessions/" + environment["RSDM_SESSION_GENERATION"]
    record = tomllib.loads(machine.succeed("cat " + directory + "/session.toml"))
    display = shlex.quote(environment["DISPLAY"])
    session += "DISPLAY=" + display + " "
    socket = "NIRI_SOCKET=" + shlex.quote(environment["NIRI_SOCKET"]) + " "
    niri = session + socket + "niri msg --json windows"
    assert dict(record["exported_environment"])["DISPLAY"] == environment["DISPLAY"]

    machine.succeed(user + "systemd-run --user --unit=rsdm-foreign-x11 --setenv=DISPLAY=" + display + " ${app} foreign")
    machine.wait_until_succeeds(niri + " | grep 'foreign 1'")
    machine.succeed(session + "rsdm app -- ${app} sequence")
    machine.wait_until_succeeds(niri + " | grep 'sequence 1'")
    application = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
    windows = json.loads(machine.succeed(niri))
    owned = [window for window in windows if window["title"].startswith("sequence ")]
    foreign = [window for window in windows if window["title"].startswith("foreign ")]
    assert len(owned) == len(foreign) == 2, windows
    assert all(window["pid"] != application["original_process"]["pid"] for window in owned), owned
    assert {window["pid"] for window in owned} == {window["pid"] for window in foreign}, windows
    owner = str(application["original_process"]["pid"])
    machine.succeed(session + "xprop -name 'foreign 1' -f _NET_WM_PID 32c -set _NET_WM_PID " + owner)
    assert machine.succeed(session + "xprop -name 'foreign 1' _NET_WM_PID").strip().endswith("= " + owner)

    machine.succeed("timeout 12s " + user + "systemctl --user stop " + application["unit"])
    result = directory + "/results/" + application["unit"] + ".toml"
    machine.wait_for_file(result)
    saved = tomllib.loads(machine.succeed("cat " + result))
    assert saved["dispatch"]["method"] == "x11_close", saved
    assert saved["dispatch"]["state"] == "sent", saved
    assert not saved["preparation"]["escalated"], saved
    assert machine.succeed("cat " + runtime + "sequence-closes").splitlines() == ["close", "close"]
    machine.fail("test -e " + runtime + "sequence-term")
    machine.fail("test -e " + runtime + "foreign-closes")
    assert {window["id"] for window in json.loads(machine.succeed(niri)) if window["title"].startswith("foreign ")} == {window["id"] for window in foreign}

    with subtest("X11 close is acknowledged while a new dialog is open"):
        machine.succeed(session + "rsdm app --on-timeout cancel -- ${app} dialog")
        machine.wait_until_succeeds(niri + " | grep 'dialog 0'")
        machine.succeed(session + "rsdm session stop >/tmp/rsdm-x11-dialog-stop.log 2>&1 &")
        machine.wait_until_succeeds(niri + " | grep 'dialog save'")
        machine.wait_until_succeeds(session + "rsdm session status | grep -F 'waiting for a new window'", timeout=8)
        status = machine.succeed(session + "rsdm session status")
        assert "method x11-close, dispatch sent" in status, status
        machine.succeed(session + "rsdm session cancel")
        machine.wait_until_succeeds(session + "rsdm session status | grep -F 'cancelled, method x11-close'")
        assert machine.succeed("cat " + runtime + "dialog-closes").splitlines() == ["close"]
        machine.fail("test -e " + runtime + "dialog-term")
        machine.succeed(niri + " | grep 'dialog save'")
        machine.succeed("touch " + runtime + "dialog-finish")
  '';
}
