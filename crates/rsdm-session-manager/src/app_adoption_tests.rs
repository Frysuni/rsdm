use super::*;

#[test]
fn adoption_only_accepts_user_application_services() {
    assert!(adopted_unit("app-org.example.Editor.service"));
    assert!(adopted_unit("app-launcher-org.example.Editor@123.service"));
    for unit in ["app-rsdm-editor@generation-1.service", "session.slice", "app-editor.scope",
        "editor.service", "app-../editor.service", "app-editor.service/child"]
    {
        assert!(!adopted_unit(unit), "{unit}");
    }
}

#[test]
fn a_service_shared_between_multiple_logins_is_not_adopted() {
    let one = ("one".into(), "user".into());
    let two = ("two".into(), "user-light".into());
    let manager = ("manager".into(), "manager".into());
    assert!(sole_login(&[one.clone(), manager.clone()], "one"));
    assert!(!sole_login(std::slice::from_ref(&two), "one"));
    assert!(!sole_login(&[one, two, manager], "one"));
    assert!(!sole_login(&[], "one"));
}
