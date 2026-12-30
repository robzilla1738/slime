//! Opt-in source attribution at synchronous native database boundaries.
//! No source expressions or workspace directory names enter the recording.
use super::super::FnEmitter;
use slime_diagnostics::{FileId, SourceMap};
use slime_mir::{Module, Span, Statement};
use std::fmt::Write as _;

fn constant(out: &mut String, name: &str, text: &str) {
    let n = text.len() + 1;
    let _ = write!(
        out,
        "@.slime.record.{name} = private unnamed_addr constant [{n} x i8] c\""
    );
    for b in text.bytes().chain([0]) {
        let _ = write!(out, "\\{b:02X}");
    }
    out.push_str("\"\n");
}

pub(crate) fn declare(out: &mut String, module: &Module, sources: &SourceMap) {
    let _ = writeln!(out, "@slime_record_events_active = external global i8");
    let _ = writeln!(
        out,
        "declare void @slime_runtime_db_site(ptr, ptr, i32, i32)"
    );
    for file in sources.files() {
        let label = file.name().rsplit(['/', '\\']).next().unwrap_or("");
        constant(out, &format!("file.{}", file.id().0), label);
    }
    for f in &module.functions {
        if f.blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .any(|s| matches!(s,Statement::CapabilityCall{cap,..} if cap=="Db"))
        {
            constant(out, &format!("func.{}", f.id.0), &f.name);
        }
    }
}

impl FnEmitter<'_> {
    pub(crate) fn begin_db_site(&mut self, span: Span) -> bool {
        if span.is_synthetic() {
            return false;
        }
        let Some(file) = self.record_files.and_then(|s| s.get(FileId(span.file))) else {
            return false;
        };
        if span.start >= span.end
            || span.end as usize > file.source().len()
            || !file.source().is_char_boundary(span.start as usize)
        {
            return false;
        }
        let pos = file.line_col(span.start);
        let t = self.tmp;
        self.tmp += 1;
        let l = self.lbl;
        self.lbl += 1;
        let _ = write!(
            self.out,
            "  %rec_ev_{t} = load atomic i8, ptr @slime_record_events_active monotonic, align 1\n\
               %rec_ev_on_{t} = icmp ne i8 %rec_ev_{t}, 0\n\
               br i1 %rec_ev_on_{t}, label %rec_site_on_{l}, label %rec_site_end_{l}\n\
             rec_site_on_{l}:\n\
               call void @slime_runtime_db_site(ptr @.slime.record.file.{}, ptr @.slime.record.func.{}, i32 {}, i32 {})\n\
               br label %rec_site_end_{l}\n\
             rec_site_end_{l}:\n",
            span.file, self.f.id.0, pos.line, pos.column
        );
        true
    }
    pub(crate) fn end_db_site(&mut self) {
        let t = self.tmp;
        self.tmp += 1;
        let l = self.lbl;
        self.lbl += 1;
        let _ = write!(
            self.out,
            "  %rec_ev_{t} = load atomic i8, ptr @slime_record_events_active monotonic, align 1\n\
               %rec_ev_on_{t} = icmp ne i8 %rec_ev_{t}, 0\n\
               br i1 %rec_ev_on_{t}, label %rec_site_on_{l}, label %rec_site_end_{l}\n\
             rec_site_on_{l}:\n\
               call void @slime_runtime_db_site(ptr null, ptr null, i32 0, i32 0)\n\
               br label %rec_site_end_{l}\n\
             rec_site_end_{l}:\n"
        );
    }
}
