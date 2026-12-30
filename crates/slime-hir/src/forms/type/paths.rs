//! Type path name resolution.

use crate::forms::prelude::*;

impl<'a> LowerCtx<'a> {
    pub(crate) fn resolve_type_path(&self, segments: &[String], span: Span) -> Resolution {
        if segments.is_empty() {
            return Resolution::Error;
        }
        let first = &segments[0];
        if let Some(name) = self.names.qualified(span, segments) {
            if let Some(&id) = self.symbols.get(&name) {
                return Resolution::Def(id);
            }
        }
        if segments.len() == 2 && segments[0] == "FmtError" && segments[1] == "BufferTooSmall" {
            return Resolution::Builtin(BuiltinSym::FmtError);
        }
        if segments.len() == 2 {
            if let Some(b) = match segments[0].as_str() {
                "RecvState" => Some(BuiltinSym::RecvState),
                "SendOwnedResult" => Some(BuiltinSym::SendOwnedResult),
                "RecvWaitResult" => Some(BuiltinSym::RecvWaitResult),
                "SendWaitResult" => Some(BuiltinSym::SendWaitResult),
                "WaitEvent" => Some(BuiltinSym::WaitEvent),
                "IoError" => Some(BuiltinSym::IoError),
                "DbError" => Some(BuiltinSym::DbError),
                _ => None,
            } {
                return Resolution::Builtin(b);
            }
        }
        if segments.len() == 1 {
            if first == "Self" {
                return Resolution::SelfType(self.self_type_stack.last().copied().flatten().map(|id| self.constructor_def(id)));
            }
            if let Some((idx, name)) = self.lookup_type_param(first) {
                return Resolution::TypeParam(idx, name);
            }
            if let Some(def_id) = self.lookup_def(span, first) {
                return Resolution::Def(def_id);
            }
            if let Some(b) = BuiltinSym::from_name(first) {
                return Resolution::Builtin(b);
            }
        } else if let Some(variant) = self.variant_path(segments, span) {
            return variant;
        } else if let Some(def_id) = self.lookup_def(span, first) {
            return Resolution::Def(def_id);
        }
        Resolution::Error
    }
}
