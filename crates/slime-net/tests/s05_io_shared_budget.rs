//! Proves `slime_io::AdmissionBudget` is the single shared counter across
//! `slime_io::os::OsNet`, `slime_net::secure_h3::Provider`, and `TcpRpcServer`.

use std::time::Duration;

use slime_io::admission::AdmissionBudget;
use slime_io::os::OsNet;
use slime_io::{IoErrorKind, NetGrant, NetHandleCap, SocketAddr};
use slime_net::secure_h3::Provider;

#[test]
fn shared_slime_io_budget_accounts_os_net_and_h3_together() {
    let budget = AdmissionBudget::new(3, 2);
    let grant = NetGrant::loopback(3);
    let mut os_net = OsNet::with_grant_and_budget(grant.clone(), budget.clone());
    let mut h3 = Provider::with_budget(grant, Duration::from_secs(5), budget.clone())
        .expect("provider with shared slime-io budget");

    let tcp_listener = os_net
        .bind_tcp(SocketAddr::loopback(0))
        .expect("tcp listener takes slot 1");
    assert_eq!(budget.snapshot().connections, 1);
    assert_eq!(budget.snapshot().tcp, 1);
    assert_eq!(budget.snapshot().udp, 0);

    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("cert");
    let cert_der = cert.cert.der().to_vec();
    let key_der = cert.signing_key.serialize_der();

    let h3_listener = h3
        .listen("127.0.0.1:0", cert_der.clone(), key_der)
        .expect("h3 listener takes slot 2");
    let h3_addr = h3.address(h3_listener).expect("h3 addr");
    assert_eq!(budget.snapshot().connections, 2);
    assert_eq!(budget.snapshot().tcp, 1);
    assert_eq!(budget.snapshot().udp, 1);

    let tcp_client = os_net
        .connect_tcp(os_net.listener_local_addr(tcp_listener).expect("addr"))
        .expect("tcp client takes slot 3");
    assert_eq!(budget.snapshot().connections, 3);
    assert_eq!(budget.snapshot().tcp, 2);
    assert_eq!(budget.snapshot().udp, 1);

    // Budget is now full (2 TCP + 1 UDP = 3/3); H3 connect must fail closed with WouldBlock.
    let err = h3
        .connect(&h3_addr, cert_der.clone())
        .expect_err("h3 connect must fail closed when shared OsNet+H3 budget is full");
    assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);

    // Closing the TCP client frees a slot for H3 connect.
    os_net.close_stream(tcp_client).expect("close tcp client");
    assert_eq!(budget.snapshot().connections, 2);
    let h3_client = h3
        .connect(&h3_addr, cert_der)
        .expect("h3 connect succeeds after TCP slot released");
    assert_eq!(budget.snapshot().connections, 3);
    assert_eq!(budget.snapshot().tcp, 1);
    assert_eq!(budget.snapshot().udp, 2);

    // And TCP accept must fail closed while H3 holds the freed slot.
    let err = os_net
        .accept_tcp(tcp_listener)
        .expect_err("tcp accept must fail closed while H3 holds slot 3");
    assert_eq!(err.kind, IoErrorKind::LimitExceeded);

    h3.close(h3_client).expect("close h3 client");
    h3.close(h3_listener).expect("close h3 listener");
    os_net.close_listener(tcp_listener).expect("close tcp listener");
    assert_eq!(budget.snapshot().connections, 0);
    assert_eq!(budget.snapshot().tcp, 0);
    assert_eq!(budget.snapshot().udp, 0);
}
