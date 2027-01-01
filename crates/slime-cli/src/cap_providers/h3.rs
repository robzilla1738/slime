//! Keep network state and permissions scoped to one real host.
use super::{bytes_to_val, res_err, res_ok, val_to_bytes, val_to_string, val_to_u64};
use super::{IoErrorKind, NetGrant, TrapCode, Value};
use slime_net::secure_h3::Provider;
use std::{io, time::Duration};

pub(super) struct Http3 {
    grant: NetGrant,
    provider: Option<Provider>,
}

fn failure(err: io::Error) -> Value {
    use io::ErrorKind;
    res_err(match err.kind() {
        ErrorKind::PermissionDenied => IoErrorKind::PermissionDenied,
        ErrorKind::NotFound => IoErrorKind::StaleHandle,
        ErrorKind::InvalidInput | ErrorKind::InvalidData => IoErrorKind::InvalidInput,
        ErrorKind::WouldBlock => IoErrorKind::WouldBlock,
        ErrorKind::ConnectionRefused => IoErrorKind::ConnectionRefused,
        ErrorKind::ConnectionReset => IoErrorKind::ConnectionReset,
        ErrorKind::TimedOut => IoErrorKind::TimedOut,
        ErrorKind::BrokenPipe => IoErrorKind::Closed,
        ErrorKind::UnexpectedEof => IoErrorKind::Eof,
        _ => IoErrorKind::Io,
    })
}

impl Http3 {
    pub(super) fn new(grant: NetGrant) -> Self {
        Self {
            grant,
            provider: None,
        }
    }

    pub(super) fn call(&mut self, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if self.provider.is_none() {
            match Provider::new(self.grant.clone(), Duration::from_secs(30)) {
                Ok(p) => self.provider = Some(p),
                Err(e) => return Ok(failure(e)),
            }
        }
        let host = self.provider.as_mut().ok_or(TrapCode::MissingCapability)?;
        let id = || val_to_u64(args.first());
        let text = |i| val_to_string(args.get(i));
        let bytes = |i| val_to_bytes(args.get(i));
        let unit = |()| Value::Unit;
        let data = |b: Vec<u8>| bytes_to_val(&b);
        let value = match method {
            "h3_listen" => host.listen(&text(0)?, bytes(1)?, bytes(2)?).map(Value::U64),
            "h3_address" => host.address(id()?).map(|s| bytes_to_val(s.as_bytes())),
            "h3_connect" => host.connect(&text(0)?, bytes(1)?).map(Value::U64),
            "h3_accept" => host.accept(id()?).map(Value::U64),
            "h3_open" => host
                .open(id()?, &text(1)?, &text(2)?, &bytes(3)?)
                .map(Value::U64),
            "h3_receive" => host.receive(id()?).map(Value::U64),
            "h3_response" => host.response(id()?).map(unit),
            "h3_respond" => {
                let Ok(status) = u16::try_from(val_to_u64(args.get(1))?) else {
                    return Ok(res_err(IoErrorKind::InvalidInput));
                };
                host.respond(id()?, status, &bytes(2)?).map(unit)
            }
            "h3_head" => host.head(id()?).map(data),
            "h3_read" => host.read(id()?).map(|b| data(b.unwrap_or_default())),
            "h3_trailers" => host.trailers(id()?).map(data),
            "h3_write" => host.write(id()?, bytes(1)?).map(unit),
            "h3_finish" => host.finish(id()?, &bytes(1)?).map(unit),
            "h3_close" => host.close(id()?).map(unit),
            _ => return Err(TrapCode::MissingCapability),
        };
        Ok(value.map_or_else(failure, res_ok))
    }
}
