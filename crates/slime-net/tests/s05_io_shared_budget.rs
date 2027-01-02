//! Proves `slime_io::AdmissionBudget` is the single shared counter across
//! `slime_io::os::OsNet` and `slime_net::secure_h3::Provider`.

use std::time::Duration;

use slime_io::admission::AdmissionBudget;
use slime_io::os::OsNet;
use slime_io::{IoErrorKind, NetGrant, NetHandleCap, SocketAddr};
use slime_net::secure_h3::Provider;

#[test]
fn shared_slime_io_budget_accounts_os_net_and_h3_together() {
    // Slots: 1 TCP listener + 1 H3 listener + 1 TCP client + 1 H3 client + 1 H3 accepted = 5.
    let budget = AdmissionBudget::new(5, 2);
    let grant = NetGrant::loopback(5);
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

    // Connect H3 client + server accept concurrently, taking slots 4 and 5 (5/5 full).
    let mut h3_srv = h3.clone();
    let accept_thread = std::thread::spawn(move || h3_srv.accept(h3_listener));
    let h3_client = h3
        .connect(&h3_addr, cert_der.clone())
        .expect("h3 connect takes slot 4");
    let h3_server = accept_thread
        .join()
        .expect("join accept")
        .expect("h3 accept takes slot 5");
    assert_eq!(budget.snapshot().connections, 5);
    assert_eq!(budget.snapshot().tcp, 2);
    assert_eq!(budget.snapshot().udp, 3);

    // At 5/5 (2 TCP + 3 UDP), both H3 connect and TCP accept must fail closed.
    let h3_err = h3
        .connect(&h3_addr, cert_der)
        .expect_err("h3 connect must fail closed when shared OsNet+H3 budget is full");
    assert_eq!(h3_err.kind(), std::io::ErrorKind::WouldBlock);
    let tcp_err = os_net
        .accept_tcp(tcp_listener)
        .expect_err("tcp accept must fail closed while H3 holds slots 4..=5");
    assert_eq!(tcp_err.kind, IoErrorKind::LimitExceeded);

    // Closing the TCP client frees slot 5 for TCP accept.
    os_net.close_stream(tcp_client).expect("close tcp client");
    assert_eq!(budget.snapshot().connections, 4);
    let mut accepted = None;
    for _ in 0..100 {
        match os_net.accept_tcp(tcp_listener) {
            Ok(pair) => {
                accepted = Some(pair.0);
                break;
            }
            Err(e) if e.kind == IoErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("tcp accept after slot freed: {e:?}"),
        }
    }
    let accepted = accepted.expect("accepted TCP connection");
    assert_eq!(budget.snapshot().connections, 5);
    assert_eq!(budget.snapshot().tcp, 2);
    assert_eq!(budget.snapshot().udp, 3);

    os_net.close_stream(accepted).expect("close accepted");
    h3.close(h3_server).expect("close h3 server");
    h3.close(h3_client).expect("close h3 client");
    h3.close(h3_listener).expect("close h3 listener");
    os_net.close_listener(tcp_listener).expect("close tcp listener");
    assert_eq!(budget.snapshot().connections, 0);
    assert_eq!(budget.snapshot().tcp, 0);
    assert_eq!(budget.snapshot().udp, 0);
}
