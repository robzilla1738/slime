//! Slime type names and signatures used in diagnostics.

use slime_hir::HirModule;
use slime_syntax::ast::ParamMode;

use super::{ConstLen, InferKind, Ty};

impl Ty {
    /// Formats a type using human-readable Slime syntax.
    pub fn display(&self, hir: &HirModule) -> String {
        match self {
            Self::Unit => "()".to_owned(),
            Self::Bool => "bool".to_owned(),
            Self::Int(i) => i.as_str().to_owned(),
            Self::Float(f) => f.as_str().to_owned(),
            Self::Char => "char".to_owned(),
            Self::Str => "str".to_owned(),
            Self::String => "String".to_owned(),
            Self::Vec(el, n) => format!("vec{n}{}", el.suffix()),
            Self::Mat(n) => format!("mat{n}"),
            Self::GpuResource(kind) => kind.spelling().to_owned(),
            Self::Named(id, args) => {
                let name = hir.def(*id).map(|d| d.name.as_str()).unwrap_or("?");
                if args.is_empty() {
                    name.to_owned()
                } else {
                    let inner: Vec<String> = args.iter().map(|a| a.display(hir)).collect();
                    format!("{name}<{}>", inner.join(", "))
                }
            }
            Self::Option(t) => format!("Option<{}>", t.display(hir)),
            Self::Result(t, e) => format!("Result<{}, {}>", t.display(hir), e.display(hir)),
            Self::VecList(t) => format!("Vec<{}>", t.display(hir)),
            Self::Table(t) => format!("table<{}>", t.display(hir)),
            Self::Columns(t) => format!("columns<{}>", t.display(hir)),
            Self::ColumnsView { elem, fields } => {
                format!("columns<{}, {}>", elem.display(hir), fields.join(", "))
            }
            Self::Id(t) => format!("Id<{}>", t.display(hir)),
            Self::Map(k, v) => format!("Map<{}, {}>", k.display(hir), v.display(hir)),
            Self::MapEntry(k, v) => format!("MapEntry<{}, {}>", k.display(hir), v.display(hir)),
            Self::Set(t) => format!("Set<{}>", t.display(hir)),
            Self::StrSpan => "StrSpan".to_owned(),
            Self::ByteSpan => "ByteSpan".to_owned(),
            Self::StrSpan64 => "StrSpan64".to_owned(),
            Self::Owned(v) => format!("Owned<{}>", v.display(hir)),
            Self::Shared(t) => format!("Shared<{}>", t.display(hir)),
            Self::Weak(t) => format!("Weak<{}>", t.display(hir)),
            Self::Box(t) => format!("Box<{}>", t.display(hir)),
            Self::DynTrait(tid) => {
                let name = hir.traits.get(tid).map_or("?", |t| t.name.as_str());
                format!("dyn {name}")
            }
            Self::BoxDyn(tid) => {
                let name = hir.traits.get(tid).map_or("?", |t| t.name.as_str());
                format!("Box<dyn {name}>")
            }
            Self::Closure {
                kind,
                params,
                ret,
                needs,
            } => {
                let ps: Vec<String> = params.iter().map(|(_, t)| t.display(hir)).collect();
                let fx = if needs.is_empty() {
                    String::new()
                } else {
                    format!(" uses {{ {} }}", needs.join(", "))
                };
                format!(
                    "{}({}) -> {}{fx}",
                    kind.as_str(),
                    ps.join(", "),
                    ret.display(hir)
                )
            }
            Self::Iter(elem) => format!("Iter<{}>", elem.display(hir)),
            Self::Ptr(t) => format!("Ptr<{}>", t.display(hir)),
            Self::MutPtr(t) => format!("MutPtr<{}>", t.display(hir)),
            Self::Secret(t) => format!("Secret<{}>", t.display(hir)),
            Self::Wrapping(t) => format!("Wrapping<{}>", t.display(hir)),
            Self::Saturating(t) => format!("Saturating<{}>", t.display(hir)),
            Self::Decimal => "Decimal".to_owned(),
            Self::BigInt => "BigInt".to_owned(),
            Self::Chan(t) => format!("Chan<{}>", t.display(hir)),
            Self::RecvState(t) => format!("RecvState<{}>", t.display(hir)),
            Self::SendOwnedResult(t) => format!("SendOwnedResult<{}>", t.display(hir)),
            Self::RecvWaitResult(t) => format!("RecvWaitResult<{}>", t.display(hir)),
            Self::SendWaitResult(t) => format!("SendWaitResult<{}>", t.display(hir)),
            Self::WaitEvent(t) => format!("WaitEvent<{}>", t.display(hir)),
            Self::IoError => "IoError".to_owned(),
            Self::DbError => "DbError".to_owned(),
            Self::FsMeta => "FsMeta".to_owned(),
            Self::SockAddr => "SockAddr".to_owned(),
            Self::BuiltinHandle(h) => h.name().to_owned(),
            Self::Lock(t) => format!("Lock<{}>", t.display(hir)),
            Self::OnceLock(t) => format!("OnceLock<{}>", t.display(hir)),
            Self::AtomicU64 => "AtomicU64".to_owned(),
            Self::AtomicBool => "AtomicBool".to_owned(),
            Self::Tape(i) => format!("Tape<{}>", i.display(hir)),
            Self::Run(w, i) => format!("Run<{}, {}>", w.display(hir), i.display(hir)),
            Self::Branch(w, i, p) => {
                format!(
                    "Branch<{}, {}, {}>",
                    w.display(hir),
                    i.display(hir),
                    p.display(hir)
                )
            }
            Self::DiffWitness(t) => format!("DiffWitness<{}>", t.display(hir)),
            Self::TableStats => "TableStats".to_owned(),
            Self::CapacityError => "CapacityError".to_owned(),
            Self::HistoryError => "HistoryError".to_owned(),
            Self::TapeError => "TapeError".to_owned(),
            Self::CheckError => "CheckError".to_owned(),
            Self::FmtError => "FmtError".to_owned(),
            Self::ComptimeField => "<comptime field>".to_owned(),
            Self::ComptimeVariant => "<comptime variant>".to_owned(),
            Self::ComptimeProj => "<comptime field value>".to_owned(),
            Self::Array(t, Some(ConstLen::Value(n))) => format!("[{}; {n}]", t.display(hir)),
            Self::Array(t, Some(ConstLen::Param(_, name))) => {
                format!("[{}; {name}]", t.display(hir))
            }
            Self::Array(t, Some(ConstLen::Expr(e))) => {
                format!("[{}; {}]", t.display(hir), e.display())
            }
            Self::Array(t, Some(ConstLen::Infer(_))) => format!("[{}; _]", t.display(hir)),
            Self::Array(t, None) => format!("[{}; _]", t.display(hir)),
            Self::ConstVal(n) => n.to_string(),
            Self::ConstExpr(expr) => expr.display(),
            Self::Slice(t) => format!("[{}]", t.display(hir)),
            Self::View(t) => format!("view {}", t.display(hir)),
            Self::MutView(t) => format!("mut {}", t.display(hir)),
            Self::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(|e| e.display(hir)).collect();
                format!("({})", parts.join(", "))
            }
            Self::Range(t) => format!("Range<{}>", t.display(hir)),
            Self::Fn { params, ret, needs } => {
                let ps: Vec<String> = params
                    .iter()
                    .map(|(m, t)| match m {
                        ParamMode::Read => t.display(hir),
                        ParamMode::Mut => format!("mut {}", t.display(hir)),
                        ParamMode::Take => format!("take {}", t.display(hir)),
                    })
                    .collect();
                let mut signature = format!("fn({}) -> {}", ps.join(", "), ret.display(hir));
                if !needs.is_empty() {
                    signature.push_str(&format!(" uses {{ {} }}", needs.join(", ")));
                }
                signature
            }
            Self::TypeParam(_, name) => name.clone(),
            Self::TypeRef(inner) => inner.display(hir),
            Self::Capability(name) => name.clone(),
            Self::Infer(v) => match v.kind {
                InferKind::General => "_".to_owned(),
                InferKind::Int => "{integer}".to_owned(),
                InferKind::Float => "{float}".to_owned(),
                InferKind::Const => "_".to_owned(),
            },
            Self::Never => "!".to_owned(),
            Self::Error => "{error}".to_owned(),
        }
    }
}
