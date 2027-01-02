//! Declarative `macro_rules!` expander and standard Rust macro lowering to plain Slime code.

use proc_macro2::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use std::collections::BTreeMap;
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, File, Item, ItemMacro, Macro};

const MAX_EXPAND_DEPTH: usize = 16;
const MAX_EXPANDED_TOKENS: usize = 200_000;

/// Collected `macro_rules!` definitions with `#[macro_export]` entries separated from file-local ones.
#[derive(Clone, Debug, Default)]
pub struct MacroTable {
    exported: BTreeMap<String, Vec<MacroRule>>,
    local: BTreeMap<String, Vec<MacroRule>>,
}

#[derive(Clone, Debug)]
struct MacroRule {
    matcher: Vec<PatTok>,
    body: Vec<TokenTree>,
}

#[derive(Clone, Debug)]
enum PatTok {
    Lit(String),
    Group(Delimiter, Vec<PatTok>),
    Capture { name: String, frag: String },
    Repeat {
        inner: Vec<PatTok>,
        sep: Option<String>,
        kind: RepKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RepKind {
    Star,
    Plus,
    Opt,
}

#[derive(Clone, Debug, Default)]
struct Bindings {
    scalars: BTreeMap<String, Vec<TokenTree>>,
    /// Each repetition entry holds one `Bindings` scope per iteration (supporting arbitrary nesting!).
    reps: BTreeMap<usize, Vec<Bindings>>,
    /// Maps each capture name (at any nested depth) to the repetition group id that owns it.
    var_to_group: BTreeMap<String, usize>,
}

impl MacroTable {
    /// Collects only `#[macro_export] macro_rules!` items for safe cross-file sharing.
    pub fn collect_exported_from_file(&mut self, file: &File) {
        self.collect_from_items(&file.items, true);
    }

    /// Collects all `macro_rules!` items declared in `file` into the active file-local table.
    pub fn collect_from_file(&mut self, file: &File) {
        self.collect_from_items(&file.items, false);
    }

    /// Returns a file-scoped clone containing crate-wide `#[macro_export]` macros plus `file`'s own definitions.
    pub fn for_file(&self, file: &File) -> Self {
        let mut scoped = Self {
            exported: self.exported.clone(),
            local: BTreeMap::new(),
        };
        scoped.collect_from_file(file);
        scoped
    }

    /// Collects `macro_rules!` items from a slice of items, recursing into inline modules.
    fn collect_from_items(&mut self, items: &[Item], exported_only: bool) {
        for item in items {
            match item {
                Item::Macro(im) => self.register_item_macro(im, exported_only),
                Item::Mod(m) => {
                    if let Some((_, sub)) = &m.content {
                        self.collect_from_items(sub, exported_only);
                    }
                }
                _ => {}
            }
        }
    }

    fn register_item_macro(&mut self, im: &ItemMacro, exported_only: bool) {
        let Some(name) = im.ident.as_ref() else {
            return;
        };
        if !im.mac.path.is_ident("macro_rules") {
            return;
        }
        let is_exported = im.attrs.iter().any(|a| a.path().is_ident("macro_export"));
        if exported_only && !is_exported {
            return;
        }
        let rules = parse_macro_rules(&im.mac.tokens);
        if !rules.is_empty() {
            if exported_only {
                self.exported.insert(name.to_string(), rules);
            } else {
                self.local.insert(name.to_string(), rules);
            }
        }
    }

    /// Returns `true` if `name` has a collected declarative macro definition in scope.
    pub fn contains(&self, name: &str) -> bool {
        self.local.contains_key(name) || self.exported.contains_key(name)
    }

    /// Expands a declarative macro invocation into a Rust `TokenStream`, if it matches a rule.
    pub fn expand(&self, mac: &Macro, depth: usize) -> Option<TokenStream> {
        if depth >= MAX_EXPAND_DEPTH {
            return None;
        }
        let name = mac.path.segments.last()?.ident.to_string();
        let rules = self.local.get(&name).or_else(|| self.exported.get(&name))?;
        let input: Vec<TokenTree> = mac.tokens.clone().into_iter().collect();
        for rule in rules {
            let mut bindings = Bindings::default();
            if let Some(consumed) = match_seq(&rule.matcher, &input, 0, &mut bindings, &mut 0) {
                if consumed == input.len() {
                    let mut budget = MAX_EXPANDED_TOKENS;
                    let expanded = substitute_body(&rule.body, &bindings, &mut budget)?;
                    return Some(expanded.into_iter().collect());
                }
            }
        }
        None
    }

    /// Expands top-level, impl-level, statement-level, and expression-level declarative macro invocations.
    pub fn expand_file_items(&self, file: &mut File) -> usize {
        if self.local.is_empty() && self.exported.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        expand_items_in_vec(self, &mut file.items, 0, &mut count);
        let mut ev = ExprMacroExpander {
            table: self,
            expanded: &mut count,
        };
        ev.visit_file_mut(file);
        count
    }
}

fn expand_items_in_vec(table: &MacroTable, items: &mut Vec<Item>, depth: usize, count: &mut usize) {
    if depth >= MAX_EXPAND_DEPTH {
        return;
    }
    let mut out = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        match &mut item {
            Item::Mod(m) => {
                if let Some((_, sub)) = &mut m.content {
                    expand_items_in_vec(table, sub, depth + 1, count);
                }
                out.push(item);
            }
            Item::Impl(imp) => {
                let mut new_impl_items = Vec::with_capacity(imp.items.len());
                for impl_item in imp.items.drain(..) {
                    if let syn::ImplItem::Macro(im) = &impl_item {
                        if let Some(ts) = table.expand(&im.mac, depth) {
                            if let Ok(parsed) = syn::parse2::<ImplItemsWrapper>(ts) {
                                *count += 1;
                                new_impl_items.extend(parsed.0);
                                continue;
                            }
                        }
                    }
                    new_impl_items.push(impl_item);
                }
                imp.items = new_impl_items;
                out.push(item);
            }
            Item::Macro(im) if im.ident.is_none() => {
                if let Some(ts) = table.expand(&im.mac, depth) {
                    if let Ok(mut parsed) = syn::parse2::<File>(ts) {
                        *count += 1;
                        expand_items_in_vec(table, &mut parsed.items, depth + 1, count);
                        out.extend(parsed.items);
                        continue;
                    }
                }
                out.push(item);
            }
            _ => out.push(item),
        }
    }
    *items = out;
}

struct ImplItemsWrapper(Vec<syn::ImplItem>);

impl syn::parse::Parse for ImplItemsWrapper {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let mut out = Vec::new();
        while !input.is_empty() {
            out.push(input.parse()?);
        }
        Ok(Self(out))
    }
}

struct ExprMacroExpander<'a> {
    table: &'a MacroTable,
    expanded: &'a mut usize,
}

struct StmtsWrapper(Vec<syn::Stmt>);

impl syn::parse::Parse for StmtsWrapper {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let mut out = Vec::new();
        while !input.is_empty() {
            out.push(input.parse()?);
        }
        Ok(Self(out))
    }
}

impl VisitMut for ExprMacroExpander<'_> {
    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        let mut out = Vec::with_capacity(block.stmts.len());
        for stmt in block.stmts.drain(..) {
            if let syn::Stmt::Macro(sm) = &stmt {
                if let Some(ts) = self.table.expand(&sm.mac, 0) {
                    if let Ok(parsed) = syn::parse2::<StmtsWrapper>(ts.clone()) {
                        *self.expanded += 1;
                        out.extend(parsed.0);
                        continue;
                    }
                    if let Ok(expr) = syn::parse2::<Expr>(ts) {
                        *self.expanded += 1;
                        out.push(syn::Stmt::Expr(expr, sm.semi_token));
                        continue;
                    }
                }
            }
            out.push(stmt);
        }
        block.stmts = out;
        visit_mut::visit_block_mut(self, block);
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if let Expr::Macro(em) = expr {
            if let Some(ts) = self.table.expand(&em.mac, 0) {
                if let Ok(new_expr) = syn::parse2::<Expr>(ts) {
                    *self.expanded += 1;
                    *expr = new_expr;
                }
            }
        }
        visit_mut::visit_expr_mut(self, expr);
    }

    fn visit_pat_mut(&mut self, pat: &mut syn::Pat) {
        if let syn::Pat::Macro(pm) = pat {
            if let Some(ts) = self.table.expand(&pm.mac, 0) {
                if let Ok(new_pat) = syn::parse::Parser::parse2(syn::Pat::parse_multi_with_leading_vert, ts) {
                    *self.expanded += 1;
                    *pat = new_pat;
                }
            }
        }
        visit_mut::visit_pat_mut(self, pat);
    }
}

fn parse_macro_rules(tokens: &TokenStream) -> Vec<MacroRule> {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    let mut rules = Vec::new();
    let mut i = 0usize;
    while i < tts.len() {
        let TokenTree::Group(pat_group) = &tts[i] else {
            break;
        };
        i += 1;
        // expect `=>`
        if !matches!(&tts.get(i), Some(TokenTree::Punct(p)) if p.as_char() == '=')
            || !matches!(&tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '>')
        {
            break;
        }
        i += 2;
        let Some(TokenTree::Group(body_group)) = tts.get(i) else {
            break;
        };
        i += 1;
        if let Some(TokenTree::Punct(p)) = tts.get(i) {
            if p.as_char() == ';' {
                i += 1;
            }
        }
        let pat_tts: Vec<TokenTree> = pat_group.stream().into_iter().collect();
        let body_tts: Vec<TokenTree> = body_group.stream().into_iter().collect();
        if let Some(matcher) = parse_pat_seq(&pat_tts) {
            rules.push(MacroRule {
                matcher,
                body: body_tts,
            });
        }
    }
    rules
}

fn parse_pat_seq(tts: &[TokenTree]) -> Option<Vec<PatTok>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < tts.len() {
        match &tts[i] {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                i += 1;
                match tts.get(i)? {
                    TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis => {
                        let inner_tts: Vec<TokenTree> = g.stream().into_iter().collect();
                        let inner = parse_pat_seq(&inner_tts)?;
                        i += 1;
                        let mut sep = None;
                        let kind = match tts.get(i)? {
                            TokenTree::Punct(q) if q.as_char() == '*' => {
                                i += 1;
                                RepKind::Star
                            }
                            TokenTree::Punct(q) if q.as_char() == '+' => {
                                i += 1;
                                RepKind::Plus
                            }
                            TokenTree::Punct(q) if q.as_char() == '?' => {
                                i += 1;
                                RepKind::Opt
                            }
                            TokenTree::Punct(s) => {
                                sep = Some(s.as_char().to_string());
                                i += 1;
                                let q = match tts.get(i)? {
                                    TokenTree::Punct(q) => q.as_char(),
                                    _ => return None,
                                };
                                i += 1;
                                match q {
                                    '*' => RepKind::Star,
                                    '+' => RepKind::Plus,
                                    '?' => RepKind::Opt,
                                    _ => return None,
                                }
                            }
                            _ => return None,
                        };
                        out.push(PatTok::Repeat { inner, sep, kind });
                    }
                    TokenTree::Ident(id) => {
                        let name = id.to_string();
                        i += 1;
                        if !matches!(tts.get(i), Some(TokenTree::Punct(c)) if c.as_char() == ':') {
                            return None;
                        }
                        i += 1;
                        let Some(TokenTree::Ident(frag)) = tts.get(i) else {
                            return None;
                        };
                        i += 1;
                        out.push(PatTok::Capture {
                            name,
                            frag: frag.to_string(),
                        });
                    }
                    _ => return None,
                }
            }
            TokenTree::Group(g) => {
                let inner_tts: Vec<TokenTree> = g.stream().into_iter().collect();
                let inner = parse_pat_seq(&inner_tts)?;
                out.push(PatTok::Group(g.delimiter(), inner));
                i += 1;
            }
            other => {
                out.push(PatTok::Lit(other.to_string()));
                i += 1;
            }
        }
    }
    Some(out)
}

fn match_seq(
    pat: &[PatTok],
    input: &[TokenTree],
    start: usize,
    bindings: &mut Bindings,
    next_group_id: &mut usize,
) -> Option<usize> {
    let mut pos = start;
    for p in pat {
        match p {
            PatTok::Lit(expected) => {
                let tok = input.get(pos)?;
                if tok.to_string() != *expected {
                    return None;
                }
                pos += 1;
            }
            PatTok::Group(delim, inner) => {
                let TokenTree::Group(g) = input.get(pos)? else {
                    return None;
                };
                if g.delimiter() != *delim {
                    return None;
                }
                let inner_in: Vec<TokenTree> = g.stream().into_iter().collect();
                let consumed = match_seq(inner, &inner_in, 0, bindings, next_group_id)?;
                if consumed != inner_in.len() {
                    return None;
                }
                pos += 1;
            }
            PatTok::Capture { name, frag } => {
                let (end, slice) = match_fragment(frag, input, pos)?;
                bindings.scalars.insert(name.clone(), slice.to_vec());
                pos = end;
            }
            PatTok::Repeat { inner, sep, kind } => {
                let group_id = *next_group_id;
                *next_group_id += 1;
                let cap_names = collect_capture_names(inner);
                for n in &cap_names {
                    bindings.var_to_group.insert(n.clone(), group_id);
                }
                let mut iterations = Vec::new();
                loop {
                    let mut saved_pos = pos;
                    if !iterations.is_empty() {
                        if let Some(s) = sep {
                            match input.get(saved_pos) {
                                Some(tok) if tok.to_string() == *s => saved_pos += 1,
                                _ => break,
                            }
                        }
                    }
                    let mut sub = Bindings::default();
                    let Some(next_pos) = match_seq(inner, input, saved_pos, &mut sub, next_group_id) else {
                        break;
                    };
                    if next_pos == saved_pos {
                        break;
                    }
                    iterations.push(sub);
                    pos = next_pos;
                    if *kind == RepKind::Opt {
                        break;
                    }
                }
                let count = iterations.len();
                bindings.reps.insert(group_id, iterations);
                if count > 0 {
                    if let Some(s) = sep {
                        if input.get(pos).is_some_and(|t| t.to_string() == *s)
                            && !matches!(pat.last(), Some(PatTok::Lit(l)) if l == s)
                        {
                            pos += 1;
                        }
                    }
                }
                if *kind == RepKind::Plus && count == 0 {
                    return None;
                }
            }
        }
    }
    Some(pos)
}

fn collect_capture_names(pat: &[PatTok]) -> Vec<String> {
    let mut out = Vec::new();
    for p in pat {
        match p {
            PatTok::Capture { name, .. } => out.push(name.clone()),
            PatTok::Group(_, inner) | PatTok::Repeat { inner, .. } => {
                out.extend(collect_capture_names(inner));
            }
            PatTok::Lit(_) => {}
        }
    }
    out
}

fn match_fragment<'a>(frag: &str, input: &'a [TokenTree], start: usize) -> Option<(usize, &'a [TokenTree])> {
    let first = input.get(start)?;
    match frag {
        "ident" => {
            if matches!(first, TokenTree::Ident(_)) {
                Some((start + 1, &input[start..start + 1]))
            } else {
                None
            }
        }
        "literal" => {
            if matches!(first, TokenTree::Literal(_)) {
                Some((start + 1, &input[start..start + 1]))
            } else if matches!(first, TokenTree::Punct(p) if p.as_char() == '-')
                && matches!(input.get(start + 1), Some(TokenTree::Literal(_)))
            {
                Some((start + 2, &input[start..start + 2]))
            } else {
                None
            }
        }
        "tt" => Some((start + 1, &input[start..start + 1])),
        "block" => {
            if matches!(first, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace) {
                Some((start + 1, &input[start..start + 1]))
            } else {
                None
            }
        }
        "vis" => {
            if let TokenTree::Ident(id) = first {
                if id == "pub" {
                    if matches!(input.get(start + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
                        return Some((start + 2, &input[start..start + 2]));
                    }
                    return Some((start + 1, &input[start..start + 1]));
                }
            }
            Some((start, &input[start..start]))
        }
        "expr" | "ty" | "path" | "pat" | "pat_param" | "meta" | "stmt" => {
            // Consume tokens until a top-level delimiter `,` / `;` / `=>` / `:` (for field lists).
            let mut end = start;
            let mut angle_depth = 0usize;
            while end < input.len() {
                match &input[end] {
                    TokenTree::Punct(p) if p.as_char() == '<' && frag == "ty" => {
                        angle_depth += 1;
                        end += 1;
                    }
                    TokenTree::Punct(p) if p.as_char() == '>' && angle_depth > 0 => {
                        angle_depth -= 1;
                        end += 1;
                    }
                    TokenTree::Punct(p) if angle_depth == 0 => {
                        let ch = p.as_char();
                        if ch == ',' || ch == ';' {
                            break;
                        }
                        if ch == '=' && matches!(input.get(end + 1), Some(TokenTree::Punct(n)) if n.as_char() == '>') {
                            break;
                        }
                        if ch == ':' && frag == "path" && !matches!(input.get(end + 1), Some(TokenTree::Punct(n)) if n.as_char() == ':') {
                            break;
                        }
                        end += 1;
                    }
                    _ => end += 1,
                }
            }
            if end == start {
                None
            } else {
                Some((end, &input[start..end]))
            }
        }
        _ => Some((start + 1, &input[start..start + 1])),
    }
}

fn substitute_body(
    body: &[TokenTree],
    bindings: &Bindings,
    budget: &mut usize,
) -> Option<Vec<TokenTree>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        if *budget == 0 {
            return None;
        }
        match &body[i] {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                i += 1;
                match body.get(i)? {
                    TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis => {
                        let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                        i += 1;
                        let mut sep = None;
                        let kind = match body.get(i)? {
                            TokenTree::Punct(q) if q.as_char() == '*' => {
                                i += 1;
                                RepKind::Star
                            }
                            TokenTree::Punct(q) if q.as_char() == '+' => {
                                i += 1;
                                RepKind::Plus
                            }
                            TokenTree::Punct(q) if q.as_char() == '?' => {
                                i += 1;
                                RepKind::Opt
                            }
                            TokenTree::Punct(s) => {
                                sep = Some(s.clone());
                                i += 1;
                                let q = match body.get(i)? {
                                    TokenTree::Punct(q) => q.as_char(),
                                    _ => return None,
                                };
                                i += 1;
                                match q {
                                    '*' => RepKind::Star,
                                    '+' => RepKind::Plus,
                                    '?' => RepKind::Opt,
                                    _ => return None,
                                }
                            }
                            _ => return None,
                        };
                        let Some(group_id) = find_rep_group(&inner, bindings) else {
                            continue;
                        };
                        let iters = bindings.reps.get(&group_id)?;
                        if kind == RepKind::Plus && iters.is_empty() {
                            return None;
                        }
                        let limit = if kind == RepKind::Opt { iters.len().min(1) } else { iters.len() };
                        for (idx, iter_scope) in iters.iter().take(limit).enumerate() {
                            if idx > 0 {
                                if let Some(s) = &sep {
                                    out.push(TokenTree::Punct(s.clone()));
                                }
                            }
                            // Inherit outer scalars so nested bodies can reference outer `$ty`.
                            let mut merged = iter_scope.clone();
                            for (k, v) in &bindings.scalars {
                                merged.scalars.entry(k.clone()).or_insert_with(|| v.clone());
                            }
                            let piece = substitute_body(&inner, &merged, budget)?;
                            *budget = budget.saturating_sub(piece.len());
                            out.extend(piece);
                        }
                    }
                    TokenTree::Ident(id) => {
                        let name = id.to_string();
                        i += 1;
                        if name == "crate" {
                            out.push(TokenTree::Ident(Ident::new("crate", Span::call_site())));
                        } else if let Some(vals) = bindings.scalars.get(&name) {
                            *budget = budget.saturating_sub(vals.len());
                            out.extend(vals.iter().cloned());
                        } else {
                            out.push(TokenTree::Punct(Punct::new('$', Spacing::Joint)));
                            out.push(TokenTree::Ident(id.clone()));
                        }
                    }
                    other => {
                        out.push(TokenTree::Punct(Punct::new('$', Spacing::Joint)));
                        out.push(other.clone());
                        i += 1;
                    }
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let expanded = substitute_body(&inner, bindings, budget)?;
                out.push(TokenTree::Group(Group::new(g.delimiter(), expanded.into_iter().collect())));
                i += 1;
            }
            other => {
                out.push(other.clone());
                *budget = budget.saturating_sub(1);
                i += 1;
            }
        }
    }
    Some(out)
}

fn find_rep_group(body: &[TokenTree], bindings: &Bindings) -> Option<usize> {
    let mut i = 0usize;
    while i < body.len() {
        match &body[i] {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                if let Some(TokenTree::Ident(id)) = body.get(i + 1) {
                    if let Some(&gid) = bindings.var_to_group.get(&id.to_string()) {
                        return Some(gid);
                    }
                }
                i += 2;
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                if let Some(gid) = find_rep_group(&inner, bindings) {
                    return Some(gid);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Evaluates simple `concat!("a", "b", stringify!(foo))` expressions into a single string literal.
pub fn eval_concat_args(tokens: &TokenStream) -> Option<String> {
    let mut out = String::new();
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    let mut i = 0usize;
    while i < tts.len() {
        match &tts[i] {
            TokenTree::Literal(lit) => {
                if let Ok(s) = syn::parse2::<syn::LitStr>(TokenStream::from(TokenTree::Literal(lit.clone()))) {
                    out.push_str(&s.value());
                } else {
                    out.push_str(&lit.to_string());
                }
                i += 1;
            }
            TokenTree::Ident(id)
                if id == "stringify"
                    && matches!(tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                    && matches!(tts.get(i + 2), Some(TokenTree::Group(_))) =>
            {
                if let Some(TokenTree::Group(g)) = tts.get(i + 2) {
                    out.push_str(&g.stream().to_string());
                }
                i += 3;
            }
            TokenTree::Punct(p) if p.as_char() == ',' => i += 1,
            _ => return None,
        }
    }
    Some(out)
}

/// Parsed `(format_string, positional_args, named_args)` tuple from a format-like macro invocation.
pub type FormatMacroArgs = (String, Vec<Expr>, Vec<(String, Expr)>);

/// Parses a `format!` / `println!` / `assert!` argument list into `(format_str, positional_args, named_args)`.
pub fn parse_format_macro_args(tokens: &TokenStream) -> Option<FormatMacroArgs> {
    let parsed: syn::punctuated::Punctuated<MacroArg, syn::Token![,]> =
        syn::parse::Parser::parse2(syn::punctuated::Punctuated::parse_terminated, tokens.clone()).ok()?;
    let mut iter = parsed.into_iter();
    let first = iter.next()?;
    let fmt_str = match first {
        MacroArg::Expr(Expr::Lit(el)) => match el.lit {
            syn::Lit::Str(ls) => ls.value(),
            _ => return None,
        },
        MacroArg::Expr(Expr::Macro(em)) if em.mac.path.is_ident("concat") => {
            eval_concat_args(&em.mac.tokens)?
        }
        _ => return None,
    };
    let mut pos = Vec::new();
    let mut named = Vec::new();
    for arg in iter {
        match arg {
            MacroArg::Named(k, e) => named.push((k, e)),
            MacroArg::Expr(e) => pos.push(e),
        }
    }
    Some((fmt_str, pos, named))
}

enum MacroArg {
    Named(String, Expr),
    Expr(Expr),
}

impl syn::parse::Parse for MacroArg {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::Ident) && input.peek2(syn::Token![=]) && !input.peek2(syn::Token![==]) {
            let ident: syn::Ident = input.parse()?;
            let _eq: syn::Token![=] = input.parse()?;
            let expr: Expr = input.parse()?;
            return Ok(Self::Named(ident.to_string(), expr));
        }
        Ok(Self::Expr(input.parse()?))
    }
}

/// Result of lowering a Rust format string into Slime Edition 0.5 interpolation.
#[derive(Clone, Debug)]
pub struct FormattedString {
    /// Rendered Slime string literal text.
    pub text: String,
    /// Review diagnostic codes triggered (e.g. `M_FORMAT_SPEC`, `M_FORMAT_DUP_ARG`).
    pub flags: Vec<(&'static str, String)>,
}

/// Result of rendering a single `{...}` interpolation slot inside a format string.
#[derive(Clone, Debug)]
pub(crate) struct FormatSlot {
    pub prefix: &'static str,
    pub expr: String,
    pub spec: Option<String>,
}

/// Converts a Rust literal string + args into Slime Edition 0.5 interpolated string literal text.
pub fn render_slime_format_string<F>(
    fmt: &str,
    pos_args: &[Expr],
    named_args: &[(String, Expr)],
    mut render_expr: F,
) -> FormattedString
where
    F: FnMut(&Expr) -> String,
{
    render_format_with_spec(fmt, pos_args, named_args, |expr, name, _| FormatSlot {
        prefix: "",
        expr: expr.map_or_else(|| crate::keywords::escape_ident(name), &mut render_expr),
        spec: None,
    })
}

pub(crate) fn render_format_with_spec(
    fmt: &str,
    pos_args: &[Expr],
    named_args: &[(String, Expr)],
    mut render: impl FnMut(Option<&Expr>, &str, &str) -> FormatSlot,
) -> FormattedString {
    let mut out = String::from("\"");
    let mut flags = Vec::new();
    let mut seen_pos = std::collections::BTreeSet::new();
    let mut seen_named = std::collections::BTreeSet::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0usize;
    let mut next_pos = 0usize;
    while i < chars.len() {
        match chars[i] {
            '{' if chars.get(i + 1) == Some(&'{') => {
                out.push_str("{{");
                i += 2;
            }
            '}' if chars.get(i + 1) == Some(&'}') => {
                out.push_str("}}");
                i += 2;
            }
            '{' => {
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
                if end >= chars.len() {
                    out.push_str("{{");
                    i += 1;
                    continue;
                }
                let spec_body: String = chars[start..end].iter().collect();
                let (name_part, spec_part) = match spec_body.split_once(':') {
                    Some((n, s)) => (n, Some(s)),
                    None => (spec_body.as_str(), None),
                };
                let slot = if name_part.is_empty() {
                    if let Some(expr) = pos_args.get(next_pos) {
                        seen_pos.insert(next_pos);
                        next_pos += 1;
                        render(Some(expr), name_part, spec_part.unwrap_or(""))
                    } else {
                        FormatSlot { prefix: "", expr: String::new(), spec: None }
                    }
                } else if let Ok(idx) = name_part.parse::<usize>() {
                    if let Some(expr) = pos_args.get(idx) {
                        if !seen_pos.insert(idx) && !matches!(expr, Expr::Path(_) | Expr::Lit(_)) {
                            flags.push((
                                "M_FORMAT_DUP_ARG",
                                format!("format arg `{{{idx}}}` repeated with non-trivial expression; bind to a `let` first"),
                            ));
                        }
                        render(Some(expr), name_part, spec_part.unwrap_or(""))
                    } else {
                        FormatSlot { prefix: "", expr: String::new(), spec: None }
                    }
                } else if let Some((_, expr)) = named_args.iter().find(|(k, _)| k == name_part) {
                    if !seen_named.insert(name_part.to_owned()) && !matches!(expr, Expr::Path(_) | Expr::Lit(_)) {
                        flags.push((
                            "M_FORMAT_DUP_ARG",
                            format!("format arg `{{{name_part}}}` repeated with non-trivial expression; bind to a `let` first"),
                        ));
                    }
                    render(Some(expr), name_part, spec_part.unwrap_or(""))
                } else {
                    render(None, name_part, spec_part.unwrap_or(""))
                };
                let expr_str = slot.expr;
                let slime_spec = match slot.spec.as_deref().or(spec_part) {
                    None | Some("") => "",
                    Some(s) if is_slime_fmt_spec(s) => s,
                    Some(s) => {
                        flags.push((
                            "M_FORMAT_SPEC",
                            format!("format specifier `:{s}` is not directly equivalent in Slime"),
                        ));
                        ""
                    }
                };
                let sanitized_expr = if expr_str.contains('\n') || expr_str.starts_with('{') {
                    let collapsed = collapse_interp_expr(&expr_str);
                    if collapsed.starts_with('{') {
                        format!("({collapsed})")
                    } else {
                        collapsed
                    }
                } else {
                    expr_str
                };
                out.push_str(slot.prefix);
                out.push('{');
                out.push_str(&sanitized_expr);
                if !slime_spec.is_empty() {
                    out.push(':');
                    out.push_str(slime_spec);
                }
                out.push('}');
                i = end + 1;
            }
            '"' => {
                out.push_str("\\\"");
                i += 1;
            }
            '\\' => {
                out.push_str("\\\\");
                i += 1;
            }
            '\n' => {
                out.push_str("\\n");
                i += 1;
            }
            '\r' => {
                out.push_str("\\r");
                i += 1;
            }
            '\t' => {
                out.push_str("\\t");
                i += 1;
            }
            '\0' => {
                out.push_str("\\0");
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out.push('"');
    FormattedString { text: out, flags }
}

fn collapse_interp_expr(expr: &str) -> String {
    let lines: Vec<&str> = expr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut out = String::with_capacity(expr.len());
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            let prev = lines[i - 1];
            let needs_semi = !prev.ends_with(['{', '}', ';', ',', '(', '['])
                && !line.starts_with(['}', ')', ']', '.', ',']);
            if needs_semi {
                out.push_str("; ");
            } else {
                out.push(' ');
            }
        }
        out.push_str(line);
    }
    out
}

fn is_slime_fmt_spec(s: &str) -> bool {
    let mut rest = s;
    let mut align = None;
    // Optional align/fill (`<`, `>`, `^`), optional `+`, optional `0`, optional width digits,
    // optional `.precision`, optional radix `x`/`X`/`b`.
    // Mirrors `slime-syntax/src/fmt_spec.rs` bounds: width in 1..=1024, precision in 0..=12.
    if let Some(after) = rest.strip_prefix(['<', '>', '^']) {
        align = rest.chars().next();
        rest = after;
    } else if rest.len() >= 2
        && !matches!(rest.as_bytes()[0], b'{' | b'}')
        && matches!(rest.as_bytes()[1], b'<' | b'>' | b'^')
    {
        align = Some(rest.as_bytes()[1] as char);
        rest = &rest[2..];
    }
    if let Some(after) = rest.strip_prefix('+') {
        rest = after;
    }
    if let Some(after) = rest.strip_prefix('0') {
        if matches!(align, Some('<' | '^')) || !after.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        rest = after;
    }
    let width_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if width_end > 0 {
        let Ok(w) = rest[..width_end].parse::<u32>() else {
            return false;
        };
        if w == 0 || w > 1024 {
            return false;
        }
    }
    rest = &rest[width_end..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let prec_end = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if prec_end == 0 {
            return false;
        }
        let Ok(p) = after_dot[..prec_end].parse::<u32>() else {
            return false;
        };
        if p > 12 {
            return false;
        }
        rest = &after_dot[prec_end..];
    }
    matches!(rest, "" | "x" | "X" | "b")
}

/// Escapes a plain Rust string literal for Slime Edition 0.5 (`{` -> `{{`, `}` -> `}}`).
pub fn escape_slime_plain_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Helper to create a string `Literal` (kept used by future token builders).
#[allow(dead_code)]
pub fn str_lit(s: &str) -> TokenTree {
    TokenTree::Literal(Literal::string(s))
}
