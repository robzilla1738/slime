//! Strict Shop JSON request decoder and canonical receipt/error encoder.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkout {
    pub id: u32,
    pub sku: u32,
    pub qty: u32,
}

pub fn decode_checkout(input: &str) -> Result<Checkout, ()> {
    let mut parser = Parser::new(input.as_bytes());
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();

    let mut id: Option<u32> = None;
    let mut sku: Option<u32> = None;
    let mut qty: Option<u32> = None;

    if parser.peek() == Some(b'}') {
        return Err(());
    }
    loop {
        parser.skip_ws();
        let key = parser.parse_simple_key()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        let value = parser.parse_u32()?;
        match key {
            "id" if id.is_none() => id = Some(value),
            "sku" if sku.is_none() => sku = Some(value),
            "qty" if qty.is_none() => qty = Some(value),
            _ => return Err(()),
        }
        parser.skip_ws();
        match parser.next() {
            Some(b',') => continue,
            Some(b'}') => break,
            _ => return Err(()),
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(());
    }
    let id = id.ok_or(())?;
    let sku = sku.ok_or(())?;
    let qty = qty.ok_or(())?;
    if id == 0 || qty == 0 {
        return Err(());
    }
    Ok(Checkout { id, sku, qty })
}

pub fn encode_receipt(order: Checkout, amount: u64, stock: u32, reserved: u32, ledger: u64) -> Vec<u8> {
    format!(
        "{{\"order\":{{\"id\":{},\"sku\":{},\"qty\":{}}},\"amount\":{},\"balance\":{{\"stock\":{},\"reserved\":{},\"ledger\":{}}}}}",
        order.id, order.sku, order.qty, amount, stock, reserved, ledger
    )
    .into_bytes()
}

pub fn encode_error(status: u16) -> Vec<u8> {
    format!("{{\"status\":{}}}", status).into_bytes()
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), ()> {
        if self.next() == Some(expected) {
            Ok(())
        } else {
            Err(())
        }
    }

    fn parse_simple_key(&mut self) -> Result<&'a str, ()> {
        self.expect_byte(b'"')?;
        let start = self.pos;
        while let Some(b) = self.next() {
            if b == b'"' {
                return std::str::from_utf8(&self.bytes[start..self.pos - 1]).map_err(|_| ());
            }
            if b == b'\\' || b < 0x20 {
                return Err(());
            }
        }
        Err(())
    }

    fn parse_u32(&mut self) -> Result<u32, ()> {
        let start = self.pos;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(());
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(()),
        }
        let digits = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
        digits.parse::<u32>().map_err(|_| ())
    }
}
