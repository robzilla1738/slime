"""Derive three service variants from the held-out purchase register."""

from run import HERE

POLICY = HERE / "cancellation.contract"

# Distinguish a purchase from its wire attempt, e.g. 4102_2 retries 4102.
ATTEMPT = """fn purchase_key(raw: [u8]) -> i64 {
    let mut i = 0usize
    while i < raw.len() {
        if raw[i] == 95u8 {
            if positive(raw[i+1usize..raw.len()]) == 0i64 { return 0i64 }
            return positive(raw[0usize..i])
        }
        i += 1usize
    }
    positive(raw)
}

"""
CANCEL = """        if selected {
            println("before_commit")
            let wait = match Process.stdin_readline() {
                Some(cmd) => cmd.as_str() == "await_eof", None => false
            }
            let mut byte = [0u8; 1]
            let eof = if wait {
                match client.read(byte.as_slice(), lock_dl) { Ok(0usize) => true, _ => false }
            } else { false }
            if eof {
                return match tx.ACTION() { Ok(_) => bad(499u32), Err(_) => bad(503u32) }
            }
            let _ = tx.rollback()
            return bad(503u32)
        }
"""


def variant(name):
    assert name in {"commit", "rollback", "blind"}
    fault = name == "commit"
    source = (HERE / "service.slime").read_text()
    substitutions = {
        "fn checkout(db: DbConn,": ATTEMPT + "fn checkout(db: DbConn, mut client: TcpStream, selected: bool,",
        "dl: u64) -> Response uses { Db } {\n    if id": "dl: u64) -> Response uses { Db, Net, Clock, Process } {\n    if id",
        "    let tx = match db.begin_tx(dl)": """    let lock_dl = if selected { Clock.deadline_after_ns(15000000000u64) } else { Clock.deadline_after_ns(100000000u64) }
    match db.set_busy_deadline(lock_dl) { Ok(_) => {}, Err(_) => { return bad(503u32) } }
    let tx = match db.begin_tx(lock_dl)""",
        "        match tx.commit()": CANCEL.replace("ACTION", "commit" if fault else "rollback")
        + "        match tx.commit()",
        "uses { Db, Net, Http }": "uses { Db, Net, Http, Process, Clock }",
        "                let id = match req.header": """                let mut selected = false
                let id = match req.header""",
        "Some(v) => positive(v.as_str().as_bytes()),": """Some(v) => {
                        if Process.arg_count() == 7u32 {
                            selected = match Process.env("SLIME_STOP_REQUEST") {
                                Some(key) => key.as_str() == v.as_str(), None => false
                            }
                        }
                        purchase_key(v.as_str().as_bytes())
                    },""",
        "return checkout(db, id,": "return checkout(db, mut client, selected, id,",
        "if Process.arg_count() != 5u32": """if Process.arg_count() == 7u32 {
        let flag = Process.arg(5u32)
        let stage = Process.arg(6u32)
        if flag.as_str() != "--stop" || stage.as_str() != "before_commit" { return 2i32 }
    } else if Process.arg_count() != 5u32""",
    }
    if name == "blind":
        # This variant says 499 on the barrier command without checking EOF.
        substitutions["match client.read(byte.as_slice(), lock_dl) { Ok(0usize) => true, _ => false }"] = "true"
    for marker, text in substitutions.items():
        assert source.count(marker) == 1, marker
        source = source.replace(marker, text)
    return source
