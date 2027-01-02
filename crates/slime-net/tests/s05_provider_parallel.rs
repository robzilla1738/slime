//! One blocked listener must leave all other sessions in the process available.
#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]
use slime_io::NetGrant;
use slime_net::secure_h3::Provider;
use std::{io, time::Duration};

#[test]
fn one_registry_supports_both_sides() -> io::Result<()> {
    let id =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).expect("valid test identity");
    let cert = id.cert.der().to_vec();
    let mut host = Provider::new(NetGrant::loopback(4), Duration::from_secs(3))?;
    let listener = host.listen("127.0.0.1:0", cert.clone(), id.signing_key.serialize_der())?;
    let addr = host.address(listener)?;
    let mut worker = host.clone();
    let peer = std::thread::spawn(move || worker.accept(listener));
    let conn = host.connect(&addr, cert)?;
    let server = peer.join().expect("listener worker")?;
    assert_ne!(server, conn);
    host.close(server)?;
    host.close(conn)?;
    host.close(listener)
}
