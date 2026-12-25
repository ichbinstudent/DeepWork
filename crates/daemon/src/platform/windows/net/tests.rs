use super::*;

#[test]
fn every_server_is_covered() {
    assert_eq!(servers().len(), DOH_IPV4.len() + DOH_IPV6.len());
}

#[test]
fn servers_are_refused_while_asked_for() {
    let doh = NetWant {
        doh: true,
        ..NetWant::default()
    };
    let mut net = WindowsNet::default();
    assert_eq!(net.supported(), doh);
    net.apply(NetWant::default());
    assert!(!net.status().doh_blocked);
    net.apply(doh);
    if let Some(e) = net.status().error {
        eprintln!("skipped: needs administrator rights ({e})");
        return;
    }
    assert!(net.status().doh_blocked);
    net.apply(NetWant::default());
    assert!(!net.status().doh_blocked);
}
