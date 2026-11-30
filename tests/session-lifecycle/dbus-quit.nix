{ pkgs, rsdm }:

let
  app = pkgs.runCommandCC "test-dbus-quit-app" { nativeBuildInputs = [ pkgs.pkg-config ]; buildInputs = [ pkgs.glib ]; } ''
    cc -Wall -Wextra -Werror ${./dbus-quit-app.c} -o "$out" $(pkg-config --cflags --libs gio-2.0)
  '';
in import ./graceful-vm.nix {
  inherit pkgs rsdm;
  name = "rsdm-session-dbus-quit";
  script = ''
    machine.succeed(user + "systemd-run --user --unit=app-org.rsdm.Test.foreign.service ${app} foreign")
    machine.wait_for_file(runtime + "dbus-foreign-ready")

    for mode, method in [("owned", "dbus_quit"), ("disabled", "term"), ("argument", "term")]:
        with subtest(mode + " action discovery is scoped to the exact application"):
            machine.succeed(session + "rsdm app -- ${app} " + mode)
            machine.wait_for_file(runtime + "dbus-" + mode + "-ready")
            registered = tomllib.loads(machine.succeed("cat " + directory + "/apps/*.toml"))
            machine.succeed("timeout 8s " + user + "systemctl --user stop " + registered["unit"])
            saved = result_for(registered)
            assert saved["dispatch"]["method"] == method, saved
            assert saved["dispatch"]["state"] == "sent", saved
            assert not saved["preparation"]["escalated"], saved
            if mode == "owned":
                machine.succeed("test -e " + runtime + "dbus-owned-quit")
                assert saved["preparation"]["outcome"] == "clean", saved
            else:
                machine.fail("test -e " + runtime + "dbus-" + mode + "-quit")
            machine.succeed(user + "systemctl --user is-active --quiet app-org.rsdm.Test.foreign.service")
            machine.fail("test -e " + runtime + "dbus-foreign-quit")
  '';
}
