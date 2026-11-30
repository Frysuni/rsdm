use super::*;

#[test]
fn object_path_uses_desktop_entry_name_rules() {
    let name = BusName::try_from("org.example.Tray-App").unwrap();
    assert_eq!(action_path(&name).unwrap().as_str(), "/org/example/Tray_App");
    assert!(action_path(&BusName::try_from(":1.5").unwrap()).is_none());
}

#[test]
fn only_stateless_enabled_actions_with_no_parameters_are_eligible() {
    let empty = Signature::Unit;
    assert!(is_quit(true, &empty, &[]));
    assert!(!is_quit(false, &empty, &[]));
    assert!(!is_quit(true, &Signature::Str, &[]));
    assert!(!is_quit(true, &empty, &[OwnedVariant::try_from(Variant::from(true)).unwrap()]));
}

#[test]
fn lost_reply_is_not_permission_to_send_a_second_quit_method() {
    let lost = || Err(zbus::fdo::Error::NoReply("lost reply".into()).into());
    assert_eq!(dispatch_state(lost(), true, "test.service"), State::Intent);
    assert_eq!(dispatch_state(lost(), false, "test.service"), State::NotSent);
    assert_eq!(dispatch_state(Ok(false), false, "test.service"), State::NotSent);
    assert_eq!(dispatch_state(Ok(true), true, "test.service"), State::Sent);
}

struct Actions {
    signature: Signature,
    enabled: bool,
}

#[zbus_macros::interface(name = "org.gtk.Actions")]
impl Actions {
    fn describe(&self, action: &str) -> zbus::fdo::Result<((bool, Signature, Vec<OwnedVariant>),)> {
        if action != "quit" { return Err(zbus::fdo::Error::Failed("unknown action".into())); }
        Ok(((self.enabled, self.signature.clone(), Vec::new()),))
    }
}

#[tokio::test]
async fn discovery_checks_the_declared_action_on_the_wire() {
    for (enabled, signature, expected) in [
        (true, Signature::Unit, true),
        (false, Signature::Unit, false),
        (true, Signature::Str, false),
    ] {
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let path = "/org/example/Editor";
        let (client, server) = tokio::join!(
            zbus::connection::Builder::unix_stream(client.into_std().unwrap()).p2p().build(),
            zbus::connection::Builder::unix_stream(server.into_std().unwrap()).server(guid).p2p()
                .serve_at(path, Actions { signature, enabled }).build(),
        );
        let server = server.unwrap();
        let client = client.unwrap();
        let candidate = Candidate {
            name: OwnedBusName::try_from("org.example.Editor").unwrap(),
            owner: OwnedUniqueName::try_from(":1.5").unwrap(),
            path: OwnedObjectPath::try_from(path).unwrap(),
        };
        assert_eq!(declares_quit(&client, &candidate).await.unwrap(), expected);
        if expected {
            let actions = server.object_server().interface::<_, Actions>(path).await.unwrap();
            actions.get_mut().await.enabled = false;
            assert!(!declares_quit(&client, &candidate).await.unwrap());
        }
    }
}
