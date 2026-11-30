{ pkgs, rsdm }:

let
  family = pkgs.writeShellScript "test-term-family" ''
    trap 'touch "$XDG_RUNTIME_DIR/term-$1-$2"; exit 0' TERM
    if [ "$2" = parent ]; then
      "$0" "$1" child &
    fi
    touch "$XDG_RUNTIME_DIR/ready-$1-$2"
    while :; do sleep 0.1; done
  '';
  worker = pkgs.writeShellScript "test-app-exit" ''
    touch "$XDG_RUNTIME_DIR/ready-$1"
    while [ ! -e "$XDG_RUNTIME_DIR/quit-$1" ]; do sleep 0.02; done
    case "$1" in
      aborted) kill -ABRT "$$" ;;
      failure) exit 17 ;;
      success) exit 0 ;;
    esac
  '';
in import ./graceful-vm.nix {
  inherit pkgs rsdm;
  name = "rsdm-session-exit-results";
  script = ''
    for mode, outcome in [("success", "clean"), ("failure", "failed"), ("aborted", "failed")]:
        with subtest(mode + " records the service result before releasing the unit"):
            command = "touch " + runtime + "quit-" + mode
            machine.succeed(session + "rsdm app --quit-command " + shlex.quote(command) + " -- ${worker} " + mode)
            machine.wait_for_file(runtime + "ready-" + mode)
            app = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
            code, output = machine.execute(user + "systemctl --user stop " + app["unit"])
            saved = result_for(app)
            assert saved["dispatch"]["method"] == "command", saved
            assert saved["preparation"]["outcome"] == outcome, (code, output, saved)
            assert not saved["preparation"]["escalated"], saved
            status = machine.succeed(session + "rsdm session status")
            assert f": {outcome}, method command, dispatch sent, escalated false" in status, status

    with subtest("automatic TERM reaches the identified process group before the default timeout"):
        machine.succeed(session + "rsdm app -- ${family} auto parent")
        for process in ["parent", "child"]:
            machine.wait_for_file(runtime + "ready-auto-" + process)
        app = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
        assert app["policy"]["timeout_secs"] == 30, app
        machine.succeed("timeout 8s " + user + "systemctl --user stop " + app["unit"])
        for process in ["parent", "child"]:
            machine.wait_for_file(runtime + "term-auto-" + process)
        saved = result_for(app)
        assert saved["dispatch"]["method"] == "term", saved
        assert saved["preparation"]["outcome"] == "clean", saved
        assert not saved["preparation"]["escalated"], saved

    with subtest("explicit TERM remains directed at the main process"):
        machine.succeed(session + "rsdm app --shutdown-method term --on-timeout cancel --shutdown-timeout 1 -- ${family} explicit parent")
        machine.wait_for_file(runtime + "ready-explicit-child")
        app = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
        machine.fail("timeout 8s " + session + "rsdm session stop")
        machine.succeed("test -e " + runtime + "term-explicit-parent")
        machine.fail("test -e " + runtime + "term-explicit-child")
        machine.succeed(session + "rsdm session status | grep -F 'cancelled, method term, dispatch sent, escalated false'")
        machine.succeed(user + "systemctl --user is-active --quiet " + app["unit"])
  '';
}
