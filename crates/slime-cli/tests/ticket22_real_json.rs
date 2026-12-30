//! Regression & fuzz tests for Ticket 22: real-world JSON decoding in `std.serde`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-t22-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

const REAL_WORLD_20_SLIME: &str = r#"
use std.serde.{
    try_json_decode,
    try_json_decode_strict,
    try_json_decode_struct,
    try_json_decode_struct_strict,
    try_json_encode_struct,
    json_decode_struct,
    json_decode_struct_strict,
    JsonDecodeKind,
}

// 1. GitHub Repository
struct GhLicense { key: String, spdx_id: Option<String> }
struct GhRepo { full_name: String, stargazers_count: i64, private: bool, description: Option<String>, license: Option<GhLicense> }

// 2. GitHub Issues
struct GhLabel { name: String, color: String }
struct GhUser { login: String, id: i64 }
struct GhIssue { number: i32, title: String, labels: Vec<GhLabel>, assignee: Option<GhUser> }

// 3. GitHub Pull Request
struct GhRef { ref_name: String, sha: String }
struct GhPr { number: i32, merged: bool, merged_at: Option<String>, head: GhRef, base: GhRef }

// 4. GitHub Release
struct GhAsset { name: String, size: i64, download_count: i32 }
struct GhRelease { tag_name: String, prerelease: bool, body: Option<String>, assets: Vec<GhAsset> }

// 5. Stripe Charge
struct StripeCharge { id: String, amount: i64, currency: String, paid: bool, receipt_url: Option<String>, metadata: Map<String, String> }

// 6. Stripe Customer
struct StripeCustomer { id: String, email: Option<String>, phone: Option<String>, delinquent: bool, metadata: Map<String, String> }

// 7. Stripe Subscription
struct StripePrice { id: String, unit_amount: i64, interval: String }
struct StripeSubItem { id: String, quantity: i32, price: StripePrice }
struct StripeItems { data: Vec<StripeSubItem>, has_more: bool }
struct StripeSub { id: String, status: String, cancel_at: Option<i64>, items: StripeItems }

// 8. OpenWeather Current
struct Coord { lon: f64, lat: f64 }
struct WeatherCond { id: i32, main: String, description: String }
struct WeatherMain { temp: f64, humidity: i32 }
struct WeatherNow { name: String, coord: Coord, weather: Vec<WeatherCond>, main: WeatherMain }

// 9. OpenWeather Forecast
struct ForecastEntry { dt: i64, pop: f64, rain: Option<f64> }
struct WeatherForecast { cnt: i32, list: Vec<ForecastEntry> }

// 10. Paginated REST Users
struct RestUser { id: i32, email: Option<String>, roles: Vec<String> }
struct UsersPage { page: i32, total: i32, next_cursor: Option<String>, users: Vec<RestUser> }

// 11-12. GraphQL
struct GqlLoc { line: i32, column: i32 }
struct GqlError { message: String, locations: Vec<GqlLoc> }
struct GqlViewer { login: String, followers: i32 }
struct GqlData { viewer: GqlViewer }
struct GqlResp { data: Option<GqlData>, errors: Option<Vec<GqlError>> }

// 13. Slack Message
struct SlackMsg { text: String, user: String, thread_ts: Option<String> }
struct SlackResp { ok: bool, channel: String, ts: String, message: SlackMsg }

// 14. Discord Message
struct DiscordUser { id: String, username: String, bot: Option<bool> }
struct DiscordEmbed { title: Option<String>, url: Option<String> }
struct DiscordMsg { id: String, content: String, author: DiscordUser, embeds: Vec<DiscordEmbed>, edited_timestamp: Option<String> }

// 15. Kubernetes Pod Metadata
struct K8sMeta { name: String, namespace: String, labels: Map<String, String>, annotations: Map<String, String> }

// 16. OAuth2 Token
struct OAuthToken { access_token: String, token_type: String, expires_in: i32, refresh_token: Option<String>, scope: Option<String> }

// 17. Shipments grouped by warehouse: Map<String, Vec<ShipLine>>
struct ShipLine { sku: String, qty: i32 }
struct OrderShipments { order_id: String, shipments: Map<String, Vec<ShipLine>> }

// 18. Search Facets
struct SearchHit { id: String, score: f64 }
struct SearchResp { total: i32, hits: Vec<SearchHit>, facets: Map<String, i32>, next_cursor: Option<String> }

// 19. Feature Flags + nested maps
struct ConfigResp { env: String, flags: Map<String, bool>, weights: Map<String, f64>, overrides: Map<String, Map<String, String>> }

// 20. Analytics Event Batch
@copy
enum EventKind { Click, Purchase(i64) }
struct AnalyticsEvent { kind: EventKind, ts: i64, props: Map<String, String> }
struct AnalyticsBatch { batch_id: String, events: Vec<AnalyticsEvent> }

fn map_str_eq(m: Map<String, String>, k: str, want: str) -> bool {
    let Some(v) = m.get(k) else { return false }
    v.as_str() == want
}

fn is_purchase_499(k: EventKind) -> bool {
    match k {
        .Purchase(amt) => amt == 499i64,
        _ => false,
    }
}

fn check_20_replies() -> i32 {
    // 1
    let r1 = "{\"full_name\":\"robzilla1738/slime\",\"stargazers_count\":42,\"private\":false,\"description\":null,\"license\":{\"key\":\"mit\",\"name\":\"MIT License\"},\"html_url\":\"https://github.com/robzilla1738/slime\",\"topics\":[\"lang\",\"compiler\"]}"
    let Ok(repo) = try_json_decode.<GhRepo>(r1) else { return 1 }
    if repo.full_name != "robzilla1738/slime" || repo.stargazers_count != 42i64 || repo.description != None { return 101 }
    let Some(lic) = repo.license else { return 102 }
    if lic.key != "mit" || lic.spdx_id != None { return 103 }

    // 2 (top-level Vec<Record>)
    let r2 = "[{\"number\":7,\"title\":\"Split files\",\"labels\":[{\"name\":\"bug\",\"color\":\"d73a4a\",\"default\":true}],\"state\":\"open\"},{\"number\":8,\"title\":\"JSON\",\"labels\":[],\"assignee\":{\"login\":\"ada\",\"id\":1,\"avatar_url\":\"x\"}}]"
    let Ok(issues) = try_json_decode.<Vec<GhIssue>>(r2) else { return 2 }
    if issues.len() != 2usize || issues[0].labels[0].name != "bug" || issues[0].assignee != None { return 104 }
    let Some(a1) = issues[1].assignee.as_view() else { return 105 }
    if a1.login.as_str() != "ada" { return 106 }

    // 3
    let r3 = "{\"number\":4,\"merged\":true,\"merged_at\":\"2026-12-28T00:00:00Z\",\"head\":{\"ref_name\":\"feat\",\"sha\":\"abc\",\"repo\":{\"id\":9}},\"base\":{\"ref_name\":\"main\",\"sha\":\"def\"}}"
    let Ok(pr) = try_json_decode.<GhPr>(r3) else { return 3 }
    if !pr.merged || pr.head.sha != "abc" || pr.merged_at != Some(String.from("2026-12-28T00:00:00Z")) { return 107 }

    // 4
    let r4 = "{\"tag_name\":\"v0.0.9\",\"prerelease\":false,\"assets\":[{\"name\":\"slime-linux.tar.gz\",\"size\":4096000,\"download_count\":12,\"content_type\":\"application/gzip\"}],\"author\":{\"id\":1}}"
    let Ok(rel) = try_json_decode.<GhRelease>(r4) else { return 4 }
    if rel.tag_name != "v0.0.9" || rel.body != None || rel.assets[0].download_count != 12i32 { return 108 }

    // 5
    let r5 = "{\"id\":\"ch_1\",\"object\":\"charge\",\"amount\":2599,\"currency\":\"usd\",\"paid\":true,\"receipt_url\":null,\"metadata\":{\"order\":\"42\",\"region\":\"us-east\"}}"
    let Ok(ch) = try_json_decode.<StripeCharge>(r5) else { return 5 }
    if ch.amount != 2599i64 || ch.receipt_url != None || !map_str_eq(ch.metadata, "order", "42") { return 109 }

    // 6
    let r6 = "{\"id\":\"cus_1\",\"email\":\"a@b.com\",\"delinquent\":false,\"balance\":0,\"metadata\":{\"tier\":\"pro\"}}"
    let Ok(cus) = try_json_decode.<StripeCustomer>(r6) else { return 6 }
    if cus.phone != None || !map_str_eq(cus.metadata, "tier", "pro") { return 110 }

    // 7
    let r7 = "{\"id\":\"sub_1\",\"status\":\"active\",\"items\":{\"object\":\"list\",\"has_more\":false,\"data\":[{\"id\":\"si_1\",\"quantity\":3,\"price\":{\"id\":\"pr_1\",\"unit_amount\":1000,\"interval\":\"month\",\"nickname\":\"Pro\"}}]}}"
    let Ok(sub) = try_json_decode.<StripeSub>(r7) else { return 7 }
    if sub.cancel_at != None || sub.items.data[0].price.unit_amount != 1000i64 { return 111 }

    // 8
    let r8 = "{\"name\":\"Birmingham\",\"coord\":{\"lon\":-86.8,\"lat\":33.5},\"weather\":[{\"id\":800,\"main\":\"Clear\",\"description\":\"clear sky\",\"icon\":\"01d\"}],\"main\":{\"temp\":22.5,\"humidity\":55,\"pressure\":1016},\"visibility\":10000}"
    let Ok(wn) = try_json_decode.<WeatherNow>(r8) else { return 8 }
    if wn.name != "Birmingham" || wn.weather[0].main != "Clear" || wn.main.humidity != 55i32 { return 112 }

    // 9
    let r9 = "{\"cod\":\"200\",\"cnt\":2,\"list\":[{\"dt\":1700000000,\"pop\":0.1},{\"dt\":1700003600,\"pop\":0.8,\"rain\":2.5}]}"
    let Ok(wf) = try_json_decode.<WeatherForecast>(r9) else { return 9 }
    if wf.list[0].rain != None || wf.list[1].rain != Some(2.5) { return 113 }

    // 10
    let r10 = "{\"page\":1,\"total\":3,\"users\":[{\"id\":1,\"email\":\"a@x.io\",\"roles\":[\"admin\"]},{\"id\":2,\"roles\":[]},{\"id\":3,\"email\":\"c@x.io\",\"roles\":[\"user\"],\"extra\":true}]}"
    let Ok(up) = try_json_decode.<UsersPage>(r10) else { return 10 }
    if up.next_cursor != None || up.users.len() != 3usize || up.users[1].email != None { return 114 }

    // 11
    let r11 = "{\"data\":{\"viewer\":{\"login\":\"rob\",\"followers\":120}},\"extensions\":{\"cost\":1}}"
    let Ok(g1) = try_json_decode.<GqlResp>(r11) else { return 11 }
    if g1.errors != None { return 115 }
    let Some(d1) = g1.data else { return 116 }
    if d1.viewer.followers != 120i32 { return 117 }

    // 12
    let r12 = "{\"data\":null,\"errors\":[{\"message\":\"Not found\",\"locations\":[{\"line\":2,\"column\":5}],\"path\":[\"viewer\"]}]}"
    let Ok(g2) = try_json_decode.<GqlResp>(r12) else { return 12 }
    if g2.data != None { return 118 }
    let Some(errs) = g2.errors else { return 119 }
    if errs[0].locations[0].column != 5i32 { return 120 }

    // 13
    let r13 = "{\"ok\":true,\"channel\":\"C123\",\"ts\":\"123.45\",\"message\":{\"text\":\"hi\",\"user\":\"U1\",\"type\":\"message\"},\"response_metadata\":{\"scopes\":[]}}"
    let Ok(sl) = try_json_decode.<SlackResp>(r13) else { return 13 }
    if !sl.ok || sl.message.thread_ts != None || sl.message.text != "hi" { return 121 }

    // 14
    let r14 = "{\"id\":\"99\",\"content\":\"hello\",\"author\":{\"id\":\"1\",\"username\":\"gopher\"},\"embeds\":[{\"title\":\"Doc\"}],\"edited_timestamp\":null,\"mentions\":[]}"
    let Ok(dm) = try_json_decode.<DiscordMsg>(r14) else { return 14 }
    if dm.author.bot != None || dm.embeds[0].url != None || dm.edited_timestamp != None { return 122 }

    // 15
    let r15 = "{\"name\":\"web-0\",\"namespace\":\"prod\",\"uid\":\"u-1\",\"labels\":{\"app\":\"shop\",\"tier\":\"edge\"},\"annotations\":{\"note\":\"ok\"}}"
    let Ok(km) = try_json_decode.<K8sMeta>(r15) else { return 15 }
    if !map_str_eq(km.labels, "app", "shop") || !map_str_eq(km.annotations, "note", "ok") { return 123 }

    // 16
    let r16 = "{\"access_token\":\"tok\",\"token_type\":\"Bearer\",\"expires_in\":3600,\"unused\":12345}"
    let Ok(oa) = try_json_decode.<OAuthToken>(r16) else { return 16 }
    if oa.expires_in != 3600i32 || oa.refresh_token != None || oa.scope != None { return 124 }

    // 17
    let r17 = "{\"order_id\":\"o-9\",\"shipments\":{\"bhm\":[{\"sku\":\"a\",\"qty\":2}],\"atl\":[{\"sku\":\"b\",\"qty\":1},{\"sku\":\"c\",\"qty\":4}]}}"
    let Ok(os) = try_json_decode.<OrderShipments>(r17) else { return 17 }
    let Some(atl) = os.shipments.get("atl") else { return 125 }
    if atl.len() != 2usize || atl[1].sku != "c" { return 126 }

    // 18
    let r18 = "{\"total\":2,\"hits\":[{\"id\":\"d1\",\"score\":9.5}],\"facets\":{\"books\":12,\"music\":4},\"next_cursor\":null}"
    let Ok(sr) = try_json_decode.<SearchResp>(r18) else { return 18 }
    if sr.facets.get("books") != Some(12i32) || sr.hits[0].score != 9.5 { return 127 }

    // 19
    let r19 = "{\"env\":\"prod\",\"flags\":{\"v2\":true,\"beta\":false},\"weights\":{\"a\":0.25,\"b\":0.75},\"overrides\":{\"us\":{\"color\":\"blue\"}}}"
    let Ok(cf) = try_json_decode.<ConfigResp>(r19) else { return 19 }
    if cf.flags.get("v2") != Some(true) || cf.weights.get("b") != Some(0.75) { return 128 }
    let Some(us) = cf.overrides.get("us") else { return 129 }
    let Some(color) = us.get("color") else { return 130 }
    if color.as_str() != "blue" { return 130 }
    let Ok(cf_enc) = try_json_encode_struct(cf) else { return 134 }
    let Ok(cf_rt) = try_json_decode.<ConfigResp>(cf_enc.as_str()) else { return 135 }
    if cf_rt.flags.get("v2") != Some(true) || cf_rt.weights.get("b") != Some(0.75) { return 136 }

    // 20
    let r20 = "{\"batch_id\":\"b1\",\"sdk_version\":\"2.0\",\"events\":[{\"kind\":\"Click\",\"ts\":1,\"props\":{\"page\":\"/\"}},{\"kind\":{\"Purchase\":[499]},\"ts\":2,\"props\":{\"cur\":\"usd\"}}]}"
    let Ok(ab) = try_json_decode.<AnalyticsBatch>(r20) else { return 20 }
    if ab.events.len() != 2usize || !map_str_eq(ab.events[0].props, "page", "/") { return 131 }
    if !is_purchase_499(ab.events[1].kind) { return 132 }

    // Error path + line/column/byte_offset on multiline JSON (`users[2].email`)
    let bad_users = "{\n  \"page\": 1,\n  \"total\": 3,\n  \"users\": [\n    {\"id\": 1, \"email\": \"a@b\", \"roles\": []},\n    {\"id\": 2, \"roles\": []},\n    {\"id\": 3, \"email\": 123, \"roles\": []}\n  ]\n}"
    let Err(err) = try_json_decode.<UsersPage>(bad_users) else { return 200 }
    if err.path != "$.users[2].email" { return 201 }
    if err.line != 7usize || err.column != 24usize { return 202 }

    // Stale sibling field name must NOT leak into subsequent element error path
    let bad_elem = "{\"page\":1,\"total\":2,\"users\":[{\"id\":1,\"email\":\"ok@x\",\"roles\":[]},42]}"
    let Err(err2) = try_json_decode.<UsersPage>(bad_elem) else { return 203 }
    if err2.path != "$.users[1]" { return 204 }

    // Malformed unknown field value MUST still fail cleanly
    let bad_extra = "{\"access_token\":\"t\",\"token_type\":\"Bearer\",\"expires_in\":1,\"extra\":{\"bad\":01}}"
    let Err(err3) = try_json_decode.<OAuthToken>(bad_extra) else { return 205 }
    if err3.path != "$.extra.bad" { return 206 }

    // Opt-in strict mode rejects unknown fields AND missing Option<T> fields
    let Err(es1) = try_json_decode_strict.<OAuthToken>(r16) else { return 207 }
    match es1.kind {
        JsonDecodeKind.UnknownField | JsonDecodeKind.MissingField => {}
        _ => { return 208 }
    }
    let mut oa_buf = OAuthToken { access_token: String.new(), token_type: String.new(), expires_in: 0i32, refresh_token: Some(String.from("stale")), scope: None }
    if let Ok(_) = json_decode_struct_strict(r16, mut oa_buf) { return 209 }
    // Non-strict missing Option<T> clears stale Some(...) to None
    let Ok(_) = try_json_decode_struct(r16, mut oa_buf) else { return 210 }
    if oa_buf.refresh_token != None { return 211 }
    if let Ok(_) = try_json_decode_struct_strict("{\"access_token\":\"t\",\"token_type\":\"B\",\"expires_in\":1,\"refresh_token\":null,\"scope\":null,\"extra\":1}", mut oa_buf) {
        return 212
    }
    let Ok(_) = try_json_decode_struct_strict("{\"access_token\":\"t\",\"token_type\":\"B\",\"expires_in\":1,\"refresh_token\":null,\"scope\":null}", mut oa_buf) else {
        return 213
    }

    0
}

pub fn main() -> i32 uses { Stdio } {
    let rc = check_20_replies()
    println(rc)
    rc
}
"#;

#[test]
fn decodes_20_real_world_json_replies_across_all_backends() {
    let dir = TempDir::new("real-20");
    let pkg = dir.0.join("real20");
    dir.write(
        "real20/slime.toml",
        "[package]\nname = \"real20\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"real20\"\npath = \"src/main.slime\"\n",
    );
    dir.write("real20/src/main.slime", REAL_WORLD_20_SLIME);

    let vm = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run vm");
    assert!(
        vm.status.success(),
        "vm failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&vm.stdout),
        String::from_utf8_lossy(&vm.stderr)
    );
    let jit = slime()
        .args(["run", "--no-record", "--backend", "jit"])
        .arg(&pkg)
        .output()
        .expect("run jit");
    assert!(
        jit.status.success(),
        "jit failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&jit.stdout),
        String::from_utf8_lossy(&jit.stderr)
    );

    let out_dir = dir.0.join("dist");
    let build = slime()
        .args(["build", "--release", "--target", "native", "--out"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("build native");
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let native = Command::new(out_dir.join("real20"))
        .output()
        .expect("run native");
    assert!(native.status.success(), "native exited {:?}", native.status);

    let vm_out = String::from_utf8_lossy(&vm.stdout);
    let jit_out = String::from_utf8_lossy(&jit.stdout);
    let native_out = String::from_utf8_lossy(&native.stdout);
    assert_eq!(vm_out, "0\n0\n");
    assert_eq!(jit_out, vm_out);
    assert_eq!(native_out, vm_out);
}

const FORALL_JSON_SLIME: &str = r#"
use std.serde.{try_json_decode, try_json_decode_strict}

struct Inner { k: String, n: i32 }
struct Payload {
    id: i32,
    ok: bool,
    tag: Option<String>,
    score: f64,
    items: Vec<Inner>,
    meta: Map<String, String>,
}

test "forall arbitrary text never crashes json decoder" (forall s: String) {
    let _ = try_json_decode.<Payload>(s.as_str())
    let _ = try_json_decode_strict.<Payload>(s.as_str())
    let _ = try_json_decode.<Map<String, i32>>(s.as_str())
    let _ = try_json_decode.<Vec<Inner>>(s.as_str())
    assert true
}

fn next_rand(mut state: u64) -> u64 {
    state = state ^ (state << 13u32)
    state = state ^ (state >> 7u32)
    state = state ^ (state << 17u32)
    state
}

fn build_json(mut rng: u64, mode: usize, mut buf: String) {
    buf.clear()
    let alphabet = "{},:\"[]\\0123456789-+.eEtruefalsnull \t\r\n/bfnrtuD800idoktagscoreitemsmetaAB"
    let alen = alphabet.len()
    if mode == 0usize {
        // Pure random grammar-soup bytes
        let len = (next_rand(mut rng) % 48u64).to_usize()
        for _ in 0usize..len {
            let idx = (next_rand(mut rng) % alen.to_u64()).to_usize()
            buf.push_str(alphabet[idx..(idx + 1usize)])
        }
    } else if mode == 1usize {
        // Near-valid objects with missing/extra/malformed fields
        buf.push_str("{\"id\":")
        let v = next_rand(mut rng) % 8u64
        if v == 0u64 { buf.push_str("1") }
        else if v == 1u64 { buf.push_str("-0") }
        else if v == 2u64 { buf.push_str("01") }
        else if v == 3u64 { buf.push_str("99999999999999999999") }
        else if v == 4u64 { buf.push_str("1e309") }
        else if v == 5u64 { buf.push_str("\"str\"") }
        else if v == 6u64 { buf.push_str("null") }
        else { buf.push_str("1.") }
        buf.push_str(",\"ok\":")
        if (next_rand(mut rng) & 1u64) == 0u64 { buf.push_str("true") } else { buf.push_str("fals") }
        let s = next_rand(mut rng) % 6u64
        if s == 0u64 { buf.push_str(",\"score\":1.25e-2") }
        else if s == 1u64 { buf.push_str(",\"score\":1e-999999") }
        else if s == 2u64 { buf.push_str(",\"score\":0.0000000000000001") }
        else if s == 3u64 { buf.push_str(",\"score\":-1.7976931348623157e308") }
        else if s == 4u64 { buf.push_str(",\"score\":NaN") }
        else { buf.push_str(",\"score\":123") }
        if (next_rand(mut rng) & 1u64) == 0u64 {
            buf.push_str(",\"extra\":{\"a\":[1,2,\"\\uD800\"]}")
        }
        buf.push_str(",\"items\":[{\"k\":\"x\",\"n\":1}]")
        buf.push_str(",\"meta\":{\"m\":\"v\"}")
        if (next_rand(mut rng) & 3u64) != 0u64 { buf.push_str("}") }
    } else if mode == 2usize {
        // Escapes, surrogates, control bytes, trailing commas
        let pick = next_rand(mut rng) % 6u64
        if pick == 0u64 { buf.push_str("{\"id\":1,\"ok\":true,\"score\":0,\"items\":[],\"meta\":{\"\\uD83D\\uDE00\":\"ok\"}}") }
        else if pick == 1u64 { buf.push_str("{\"id\":1,\"ok\":true,\"score\":0,\"items\":[],\"meta\":{\"\\uD83D\":\"lone\"}}") }
        else if pick == 2u64 { buf.push_str("{\"id\":1,\"ok\":true,\"score\":0,\"items\":[],\"meta\":{\"a\":\"b\",}}") }
        else if pick == 3u64 { buf.push_str("{\"id\":1,\"ok\":true,\"score\":0,\"items\":[{\"k\":\"a\\x\",\"n\":1}],\"meta\":{}}") }
        else if pick == 4u64 { buf.push_str("{\"id\":1,\"ok\":true,\"score\":0,\"items\":[],\"meta\":{},\"tag\":\"\\u0041\"}") }
        else { buf.push_str("{\"id\":1,\"ok\":true,\"score\":0,\"items\":[],\"meta\":{},\"tag\":\"\n\"}") }
    } else {
        // Deep nesting around MAX_JSON_DEPTH
        let depth = (next_rand(mut rng) % 80u64).to_usize()
        for _ in 0usize..depth { buf.push_str("[") }
        buf.push_str("1")
        for _ in 0usize..depth { buf.push_str("]") }
    }
}

pub fn main() -> i32 uses { Stdio } {
    let mut rng = 0x5EED_CAFE_1234_5678u64
    let mut buf = String.new()
    let mut ok_count = 0usize
    let mut err_count = 0usize
    for i in 0usize..1000000usize {
        build_json(mut rng, i % 4usize, mut buf)
        match try_json_decode.<Payload>(buf.as_str()) {
            Ok(_) => { ok_count += 1usize }
            Err(e) => {
                if e.line == 0usize || e.column == 0usize {
                    println("missing line/col at {i}")
                    return 1
                }
                err_count += 1usize
            }
        }
    }
    if ok_count + err_count != 1000000usize || ok_count == 0usize || err_count == 0usize {
        println("unexpected counts")
        return 2
    }
    println("1000000 ok")
    0
}
"#;

#[test]
fn fuzzes_1m_random_and_malformed_json_inputs_without_crash() {
    let dir = TempDir::new("fuzz-1m");
    let pkg = dir.0.join("fuzz1m");
    dir.write(
        "fuzz1m/slime.toml",
        "[package]\nname = \"fuzz1m\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"fuzz1m\"\npath = \"src/main.slime\"\n",
    );
    dir.write("fuzz1m/src/main.slime", FORALL_JSON_SLIME);

    let prop = slime()
        .args(["test", "--fuzz-cases", "2000", "--seed", "42"])
        .arg(&pkg)
        .output()
        .expect("slime test forall");
    assert!(
        prop.status.success(),
        "forall property test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&prop.stdout),
        String::from_utf8_lossy(&prop.stderr)
    );

    let out_dir = dir.0.join("dist");
    let build = slime()
        .args(["build", "--release", "--target", "native", "--out"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("build fuzz1m native");
    assert!(
        build.status.success(),
        "build fuzz1m failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let native = Command::new(out_dir.join("fuzz1m"))
        .output()
        .expect("run fuzz1m native");
    assert!(
        native.status.success(),
        "fuzz1m failed ({:?}):\nstdout: {}\nstderr: {}",
        native.status,
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&native.stderr)
    );
    assert!(String::from_utf8_lossy(&native.stdout).contains("1000000 ok"));
}
