"""External packet and address clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"inet_checksum":"checksum","vlan_stack":"tags","dhcp_options":"locate","dns_txt":"join_text","cidr_cover":"blocks","ipv6_text":"compress","ip_fragment":"fragments","tcp_ack":"cumulative","mac_text":"parse_mac","route_lookup":"lookup"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    import ipaddress
    xs = [rng.randrange(256) for _ in range(n)]
    kind = "usize"
    if name == "inet_checksum":
        total = sum(int.from_bytes(bytes(xs[i:i+2]).ljust(2,b'\0'),'big') for i in range(0,n,2))
        while total > 65535:
            total = (total & 65535) + (total >> 16)
        return f"assert checksum({literal(xs,'u8')}) == {65535-total}u16"
    if name == "vlan_stack":
        ids = [rng.randrange(0,65535) for _ in xs]
        data = [0]*12
        for tag in ids:
            data += list(rng.choice([0x8100,0x88a8]).to_bytes(2,'big')+tag.to_bytes(2,'big'))
        data.extend([8,0])
        out,kind = ids, "u16"
        call = f"tags({literal(data,'u8')}, mut dst)"
    if name == "dhcp_options":
        raw, out = [0], []
        for i,x in enumerate(xs):
            k = rng.choice([7,9,7])
            if k == 7:
                out += [len(raw)+2,x%6]
            raw.extend([k,x%6]+[i]*(x%6)+[0])
        raw.extend([255,0])
        call = f"locate({literal(raw,'u8')}, 7u8, mut dst)"
    if name == "dns_txt":
        groups = [[x]*(x%7) for x in xs]
        raw = [v for a in groups for v in [len(a),*a]]
        out,kind = sum(groups,[]),"u8"
        call = f"join_text({literal(raw,'u8')}, mut dst)"
    if name == "cidr_cover":
        start = rng.randrange(1<<31)
        last = start+sum(xs)
        nets = ipaddress.summarize_address_range(ipaddress.IPv4Address(start),ipaddress.IPv4Address(last))
        out = [v for net in nets for v in [int(net.network_address),net.prefixlen]]
        kind = "u32"
        call = f"blocks({start}u32, {last}u32, mut dst)"
    if name == "ipv6_text":
        words = [rng.randrange(65536) if rng.random()<0.45 else 0 for _ in range(8)]
        ip = ipaddress.IPv6Address(b''.join(w.to_bytes(2,'big') for w in words))
        out,kind = list(ip.compressed.encode()), "u8"
        call = f"compress({literal(words,'u16')}, mut dst)"
    if name == "ip_fragment":
        mtu = 68+xs[0]
        size = sum(xs)
        chunk = ((mtu-20)//8)*8
        out,kind = [],"u16"
        offset = 0
        while size-offset > mtu-20:
            out += [8192+offset//8,chunk+20]
            offset += chunk
        out += [offset//8, size-offset+20]
        call = f"fragments({size}u16, {mtu}u16, mut dst)"
    if name == "tcp_ack":
        seq = 4294967270
        offsets = [(rng.randrange(2*n),x%7) for x in xs]
        raw = [v for p,k in offsets for v in [(seq+p)%2**32,k]]
        covered = {v for p,k in offsets for v in range(p,p+k)}
        i = 0
        while i in covered: i+=1
        return f"assert cumulative({seq}u32, {literal(raw,'u32')})? == {(seq+i)%2**32}u32"
    if name == "mac_text":
        raw = bytes(rng.randrange(256) for _ in range(6))
        addr = raw.hex(rng.choice(['-',':']))
        return f'assert parse_mac("{addr}")? == {int.from_bytes(raw,"big")}u64'
    if name == "route_lookup":
        dest = rng.randrange(2**32)
        routes = []
        for i in range(n):
            addr = rng.choice([dest, rng.randrange(2**32)])
            routes.append(ipaddress.IPv4Network((addr,rng.randrange(33)),strict=False))
        raw = [v for net in routes for v in [int(net.network_address),net.prefixlen]]
        match = max((i for i in range(n) if ipaddress.IPv4Address(dest) in routes[i]),key=lambda i:routes[i].prefixlen,default=n)
        return f"assert lookup({dest}u32, {literal(raw,'u32')})? == {match}usize"
    return f"""let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""



def cases(name):
    rng = random.Random(70237)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class PacketClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "packets_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), 7))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
