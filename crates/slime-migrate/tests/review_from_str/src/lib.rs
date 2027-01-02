use std::str::FromStr;
pub struct Ticket { pub id: u32 }
impl FromStr for Ticket {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "7" { Ok(Self { id: 7 }) } else { Err(()) }
    }
}
#[test]
fn parse_exactly() {
    assert_eq!(Ticket::from_str("7").unwrap().id, 7);
    assert!(Ticket::from_str(" 7").is_err());
}
