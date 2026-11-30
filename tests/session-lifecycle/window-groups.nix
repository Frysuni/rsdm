{ pkgs, rsdm }:

let
  app = import ./window-app.nix { inherit pkgs; };
in import ./graceful-vm.nix {
  inherit pkgs rsdm;
  name = "rsdm-session-window-groups";
  script = ''
    def wait_for_window(title):
        command = session + socket + "swaymsg -t get_tree -r | grep -F " + shlex.quote(title)
        machine.wait_until_succeeds(command)

    display = shlex.quote(values["WAYLAND_DISPLAY"])
    machine.succeed(user + "systemd-run --user --unit=rsdm-foreign-window --setenv=GSK_RENDERER=cairo --setenv=WAYLAND_DISPLAY=" + display + " ${app} foreign")
    wait_for_window("foreign 1")

    with subtest("the child's window and process finish before its launcher"):
        machine.succeed(session + "rsdm app -- ${app} group-parent")
        wait_for_window("group-parent 0")
        wait_for_window("group-child 0")
        app = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
        machine.succeed("timeout 8s " + user + "systemctl --user stop " + app["unit"])
        saved = result_for(app)
        assert saved["dispatch"]["method"] == "window_close", saved
        assert saved["preparation"]["outcome"] == "clean", saved
        assert machine.succeed("cat " + runtime + "group-close-order").splitlines() == ["group-child", "group-parent"]
        machine.fail("test -e " + runtime + "parent-closed-before-child-exit")
        machine.fail("test -e " + runtime + "group-child-term")
        machine.fail("test -e " + runtime + "group-parent-term")

    with subtest("independent windows of one process are closed in the same preparation"):
        machine.succeed(session + "rsdm app -- ${app} sequence")
        wait_for_window("sequence 1")
        app = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
        machine.succeed("timeout 8s " + user + "systemctl --user stop " + app["unit"])
        saved = result_for(app)
        assert saved["dispatch"]["method"] == "window_close", saved
        assert not saved["preparation"]["escalated"], saved
        assert machine.succeed("cat " + runtime + "sequence-closes").splitlines() == ["close", "close"]

    with subtest("a single window can open a dialog and stop waits for the user"):
        machine.succeed(session + "rsdm app --on-timeout cancel -- ${app} dialog")
        wait_for_window("dialog 0")
        machine.succeed(session + "rsdm session stop >/tmp/rsdm-dialog-stop.log 2>&1 &")
        wait_for_window("dialog save")
        machine.wait_until_succeeds(session + "rsdm session status | grep -F 'waiting for a new window'", timeout=8)
        machine.succeed(session + "rsdm session cancel")
        machine.wait_until_succeeds(session + "rsdm session status | grep -F 'cancelled, method window-close'")
        assert machine.succeed("cat " + runtime + "dialog-closes").splitlines() == ["close"]
        machine.fail("test -e " + runtime + "dialog-term")
        wait_for_window("dialog save")
        machine.succeed("touch " + runtime + "dialog-finish")

    wait_for_window("foreign 1")
    machine.fail("test -e " + runtime + "foreign-closes")
  '';
}
