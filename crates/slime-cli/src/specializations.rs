//! Join front-end instantiations to emitted IR and final symbol extents.
use crate::commands::json_escape;
use slime_interop::SizeReport;
use slime_llvm::emit::EmissionCost;
use slime_mir::Module;
use std::collections::BTreeMap;

#[derive(Default)]
pub struct BuildCosts {
    pub emission: BTreeMap<String, EmissionCost>,
    pub wasm: BTreeMap<String, u64>,
}

fn strings(values: &[String]) -> String {
    values
        .iter()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .collect::<Vec<_>>()
        .join(",")
}

impl BuildCosts {
    pub fn json(&self, mir: &Module, report: &SizeReport) -> String {
        let symbols: BTreeMap<_, _> = report
            .functions
            .iter()
            .map(|f| (f.name.as_str(), f.bytes))
            .collect();
        let mut rows = Vec::with_capacity(mir.specializations.len());
        for (symbol, cost) in &mir.specializations {
            let emission = self.emission.get(symbol);
            let linked = self
                .wasm
                .get(symbol)
                .or_else(|| symbols.get(symbol.as_str()));
            let linked = linked.map_or_else(|| "null".to_owned(), u64::to_string);
            rows.push(format!(
                r#"{{"symbol":"{}","template":"{}","type_arguments":[{}],"callbacks":[{}],"lowering_ns":{},"emitted":{},"emission_ns":{},"ir_bytes":{},"linked_body_bytes":{linked}}}"#,
                json_escape(symbol), json_escape(&cost.template), strings(&cost.arguments),
                strings(&cost.callbacks), cost.lowering.as_nanos(), emission.is_some(),
                emission.map_or(0, |e| e.elapsed.as_nanos()), emission.map_or(0, |e| e.ir_bytes),
            ));
        }
        format!("[{}]", rows.join(","))
    }
}
