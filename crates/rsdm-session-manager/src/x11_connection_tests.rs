use super::*;

#[test]
fn only_local_screen_zero_displays_are_accepted() {
    assert_eq!(local_display(":0"), Some(0));
    assert_eq!(local_display("unix:12.0"), Some(12));
    for value in ["remote:0", "localhost:0", ":0.1", ":+1", ":1/../../x", ":65536", ":"] {
        assert_eq!(local_display(value), None, "{value}");
    }
}

fn entry(family: u16, host: &[u8], screen: &[u8], cookie: &[u8]) -> Vec<u8> {
    let mut entry = family.to_be_bytes().to_vec();
    for field in [host, screen, b"MIT-MAGIC-COOKIE-1", cookie] {
        entry.extend_from_slice(&(field.len() as u16).to_be_bytes());
        entry.extend_from_slice(field);
    }
    entry
}

#[test]
fn cookies_are_scoped_to_the_local_host_and_display() {
    let wrong = [5_u8; 16];
    let good = [9_u8; 16];
    let mut data = entry(256, b"other", b"1", &wrong);
    data.extend(entry(256, b"this", b"2", &wrong));
    data.extend(entry(0, b"this", b"1", &wrong));
    data.extend(entry(256, b"this", b"1", &good));
    assert_eq!(local_cookie(&data, 1, b"this"), Some(good.as_slice()));
    data.pop();
    assert_eq!(local_cookie(&data, 1, b"this"), None);
}

#[test]
fn a_wildcard_cookie_still_requires_the_exact_display() {
    let cookie = [2_u8; 16];
    let data = entry(65535, b"", b"3", &cookie);
    assert_eq!(local_cookie(&data, 3, b"host"), Some(cookie.as_slice()));
    assert_eq!(local_cookie(&data, 4, b"host"), None);
}
