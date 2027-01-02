//! Resolve integer dimensions before array types are constructed. Declarations are
//! indexed first so a dimension can reference a later constant or an imported alias.
use slime_diagnostics::Span;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use slime_syntax::ast::{
    BinaryOp, ConstItem, Expr, ExprKind, ItemKind, Literal, Module, TypeKind, UnaryOp,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Integer {
    bits: u32,
    signed: bool,
}

impl Integer {
    fn parse(name: &str, pointer_bits: u32) -> Option<Self> {
        let signed = name.starts_with('i');
        if !signed && !name.starts_with('u') {
            return None;
        }
        let bits = match &name[1..] {
            "8" => 8,
            "16" => 16,
            "32" => 32,
            "64" => 64,
            "size" => pointer_bits,
            _ => return None,
        };
        Some(Self { bits, signed })
    }

    fn fits(self, value: i128) -> bool {
        let limit = 1i128 << (self.bits - u32::from(self.signed));
        value < limit && value >= if self.signed { -limit } else { 0 }
    }

    fn low_bits(self, value: i128) -> i128 {
        let modulus = 1i128 << self.bits;
        let bits = value & (modulus - 1);
        if self.signed && bits >= modulus / 2 {
            bits - modulus
        } else {
            bits
        }
    }
}

type Value = Result<i128, &'static str>;

pub(crate) struct Constants<'a> {
    names: &'a crate::ModuleScopes,
    tuple_structs: HashSet<&'a str>,
    enums: HashMap<&'a str, &'a slime_syntax::ast::EnumItem>,
    declarations: HashMap<&'a str, &'a ConstItem>,
    local_declarations: HashMap<String, Rc<ConstItem>>,
    locals: HashMap<String, Vec<(Span, String)>>,
    values: HashMap<String, Result<Option<i128>, &'static str>>,
    pointer_bits: u32,
}

impl<'a> Constants<'a> {
    pub fn empty(names: &'a crate::ModuleScopes, pointer_bits: u32) -> Self {
        Self {
            names,
            tuple_structs: HashSet::new(),
            enums: HashMap::new(),
            declarations: HashMap::new(),
            local_declarations: HashMap::new(),
            locals: HashMap::new(),
            values: HashMap::new(),
            pointer_bits,
        }
    }

    pub fn new(module: &'a Module, names: &'a crate::ModuleScopes, pointer_bits: u32) -> Self {
        let declarations = module
            .items
            .iter()
            .filter_map(|item| match &item.kind {
                ItemKind::Const(c) => Some((c.name.name.as_str(), c)),
                _ => None,
            })
            .collect();
        Self {
            names,
            tuple_structs: module.items.iter().filter_map(|item| match &item.kind {
                ItemKind::Struct(s) if matches!(s.body, slime_syntax::ast::StructBody::Tuple(_)) => {
                    Some(s.name.name.as_str())
                }
                _ => None,
            }).collect(),
            enums: module.items.iter().filter_map(|item| match &item.kind {
                ItemKind::Enum(e) => Some((e.name.name.as_str(), e)),
                _ => None,
            }).collect(),
            declarations,
            local_declarations: HashMap::new(),
            locals: HashMap::new(),
            values: HashMap::new(),
            pointer_bits,
        }
    }

    pub fn register_local(&mut self, span: Span, key: String, item: &ConstItem) {
        self.locals
            .entry(item.name.name.clone())
            .or_default()
            .push((span, key.clone()));
        self.local_declarations.insert(key, Rc::new(item.clone()));
    }

    fn symbol<'b>(&'b self, span: Span, name: &'b str) -> Option<&'b str> {
        if let Some(defs) = self.locals.get(name) {
            for (block, key) in defs.iter().rev() {
                if block.file == span.file && block.start <= span.start && block.end >= span.end {
                    return Some(key);
                }
            }
        }
        self.names.symbol(span, name)
    }

    fn integer_type(&self, c: &ConstItem) -> Option<Integer> {
        let TypeKind::Path(path) = &c.ty.kind else {
            return None;
        };
        Integer::parse(&path.segments.first()?.ident.name, self.pointer_bits)
    }

    pub fn declaration(&mut self, name: &str) -> Result<Option<i128>, &'static str> {
        if let Some(v) = self.values.get(name) {
            return *v;
        }
        let local = self.local_declarations.get(name).cloned();
        let c = local
            .as_deref()
            .or_else(|| self.declarations.get(name).copied())
            .ok_or("expected a named constant")?;
        let expr = c.value.as_ref().ok_or("missing constant initializer")?;
        self.values
            .insert(name.to_owned(), Err("cyclic constant definition"));
        let result = if let Some(ty) = self.integer_type(c) {
            self.eval(expr, ty, &|_| false).map(Some)
        } else {
            self.validate(expr).map(|()| None)
        };
        self.values.insert(name.to_owned(), result);
        result
    }

    fn reference(&self, expr: &Expr, local: &dyn Fn(&str) -> bool) -> Result<String, &'static str> {
        let segments = match &expr.kind {
            ExprKind::Path(path) => path.segments.iter().map(|s| s.ident.name.clone()).collect(),
            ExprKind::Field { base, field } => {
                crate::lower::expr_segments_with_field(base, &field.name)
                    .ok_or("expected a named constant")?
            }
            _ => return Err("expected a named constant"),
        };
        if segments.first().is_some_and(|name| local(name)) {
            return Err("a local binding is not a constant");
        }
        self.symbol(expr.span, &segments.join("."))
            .map(str::to_owned)
            .ok_or("unknown constant")
    }

    // A qualified tuple constructor has the same syntax as a method call.
    // Only a known variant can be expanded without executing a function.
    fn variant(&self, base: &Expr, name: &str, span: Span) -> bool {
        let Some(mut path) = crate::lower::expr_segments_with_field(base, name) else {
            return false;
        };
        if self.names.qualified(span, &path).is_some() {
            return false;
        }
        path.pop();
        let owner = path.join(".");
        self.symbol(span, &owner)
            .and_then(|symbol| self.enums.get(symbol))
            .is_some_and(|e| e.variants.iter().any(|v| v.name.name == name))
    }

    // Non-integer initializers retain their typed expression tree for the target
    // backend. Only pure constructors and operators may be expanded at use sites.
    fn validate(&mut self, expr: &Expr) -> Result<(), &'static str> {
        match &expr.kind {
            ExprKind::Literal(_) => {}
            // The expected enum selects the variant during type checking.
            // Constructor arguments still have to be constant independently.
            ExprKind::EnumShorthand { args, .. } => {
                for arg in args.iter().flatten() {
                    self.validate(&arg.value)?;
                }
            }
            ExprKind::Path(_) => {
                self.declaration(&self.reference(expr, &|_| false)?)?;
            }
            ExprKind::Field { base, field } if self.variant(base, &field.name, expr.span) => {}
            ExprKind::MethodCall { base, method, args, .. }
                if self.variant(base, &method.name, expr.span)
                    || crate::lower::expr_segments_with_field(base, &method.name)
                        .and_then(|path| self.names.qualified(expr.span, &path))
                        .is_some_and(|symbol| self.tuple_structs.contains(symbol.as_str())) =>
            {
                for arg in args {
                    self.validate(&arg.value)?;
                }
            }
            ExprKind::Field { base, .. } => match self.reference(expr, &|_| false) {
                Ok(name) if self.declarations.contains_key(name.as_str()) => {
                    self.declaration(&name)?;
                }
                _ => self.validate(base)?,
            },
            ExprKind::Unary { expr, .. } => self.validate(expr)?,
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::ArrayRepeat {
                value: lhs,
                count: rhs,
            } => {
                self.validate(lhs)?;
                self.validate(rhs)?;
            }
            ExprKind::Array(elements) | ExprKind::Tuple(elements) => {
                for element in elements {
                    self.validate(element)?;
                }
            }
            ExprKind::StructLit {
                fields, rest: None, ..
            } => {
                for field in fields {
                    if let Some(value) = &field.value {
                        self.validate(value)?;
                    } else {
                        let name = self
                            .symbol(field.name.span, &field.name.name)
                            .ok_or("unknown constant")?
                            .to_owned();
                        self.declaration(&name)?;
                    }
                }
            }
            ExprKind::Call { callee, args, .. }
                if matches!(&callee.kind,
                ExprKind::Path(path) if path.segments.len() == 1 && (
                    matches!(path.segments[0].ident.name.as_str(), "vec2" | "vec3" | "vec4" | "mat4")
                    || self.symbol(path.span, &path.segments[0].ident.name)
                        .is_some_and(|symbol| self.tuple_structs.contains(symbol))
                )) =>
            {
                for arg in args {
                    self.validate(&arg.value)?;
                }
            }
            _ => return Err("expected a compile-time constant expression"),
        }
        Ok(())
    }

    // Type-level lengths do not have HIR expression nodes of their own. Infer
    // the integer width from an explicit suffix or declaration before folding
    // so e.g. 255u8 + 1 cannot silently become a 64-bit dimension.
    fn dimension_type(&self, expr: &Expr) -> Result<Option<Integer>, &'static str> {
        match &expr.kind {
            ExprKind::Literal(Literal::Int {
                suffix: Some(suffix),
                ..
            }) => Integer::parse(suffix, self.pointer_bits)
                .map(Some)
                .ok_or("unknown integer suffix"),
            ExprKind::Path(_) | ExprKind::Field { .. } => {
                let key = self.reference(expr, &|_| false)?;
                let decl = self
                    .local_declarations
                    .get(&key)
                    .map(Rc::as_ref)
                    .or_else(|| self.declarations.get(key.as_str()).copied());
                Ok(decl.and_then(|c| self.integer_type(c)))
            }
            ExprKind::Unary { expr, .. } => self.dimension_type(expr),
            ExprKind::Binary {
                op: BinaryOp::Shl | BinaryOp::Shr,
                lhs,
                ..
            } => self.dimension_type(lhs),
            ExprKind::Binary { lhs, rhs, .. } => {
                let a = self.dimension_type(lhs)?;
                let b = self.dimension_type(rhs)?;
                if a.is_some() && b.is_some() && a != b {
                    return Err("incompatible integer types in array length");
                }
                Ok(a.or(b))
            }
            _ => Ok(None),
        }
    }

    pub fn length(
        &mut self,
        expr: &Expr,
        local: &dyn Fn(&str) -> bool,
    ) -> Result<usize, &'static str> {
        let ty = self.dimension_type(expr)?.unwrap_or(Integer {
            bits: self.pointer_bits,
            signed: false,
        });
        let n = self.eval(expr, ty, local)?;
        u32::try_from(n)
            .map(|v| v as usize)
            .map_err(|_| "array length must fit in u32")
    }

    fn eval(&mut self, expr: &Expr, ty: Integer, local: &dyn Fn(&str) -> bool) -> Value {
        use BinaryOp::*;
        const OVERFLOW: &str = "integer overflow in constant expression";
        let value = match &expr.kind {
            ExprKind::Literal(Literal::Int { text, base, .. }) => {
                i128::from_str_radix(&text.replace('_', ""), base.radix()).map_err(|_| OVERFLOW)?
            }
            ExprKind::Path(_) | ExprKind::Field { .. } => self
                .declaration(&self.reference(expr, local)?)?
                .ok_or("expected a named integer constant")?,
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr,
            } => {
                // A signed minimum has no representable positive intermediate.
                let n = match &expr.kind {
                    ExprKind::Literal(Literal::Int { text, base, .. }) => {
                        i128::from_str_radix(&text.replace('_', ""), base.radix())
                            .map_err(|_| OVERFLOW)?
                    }
                    _ => self.eval(expr, ty, local)?,
                };
                n.checked_neg().ok_or(OVERFLOW)?
            }
            ExprKind::Unary {
                op: UnaryOp::BitNot,
                expr,
            } => ty.low_bits(!self.eval(expr, ty, local)?),
            ExprKind::Binary { op, lhs, rhs } => {
                let a = self.eval(lhs, ty, local)?;
                let b = self.eval(
                    rhs,
                    if matches!(op, Shl | Shr) {
                        self.dimension_type(rhs)?.unwrap_or(Integer {
                            bits: 32,
                            signed: false,
                        })
                    } else {
                        ty
                    },
                    local,
                )?;
                match op {
                    Add => a.checked_add(b),
                    Sub => a.checked_sub(b),
                    Mul => a.checked_mul(b),
                    Div | Rem if b == 0 => return Err("division by zero in constant expression"),
                    Div => a.checked_div(b),
                    Rem if b == -1 && !ty.fits(-a) => None,
                    Rem => a.checked_rem(b),
                    BitAnd => Some(a & b),
                    BitOr => Some(a | b),
                    BitXor => Some(a ^ b),
                    Shl | Shr if b < 0 || b >= i128::from(ty.bits) => None,
                    Shl => Some(ty.low_bits(a << b)),
                    Shr => Some(a >> b),
                    _ => return Err("expected an integer operator"),
                }
                .ok_or(OVERFLOW)?
            }
            _ => return Err("expected a compile-time integer expression"),
        };
        if ty.fits(value) {
            Ok(value)
        } else {
            Err(OVERFLOW)
        }
    }
}
