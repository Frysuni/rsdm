{ pkgs, rsdm }:

let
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
  '';
}
