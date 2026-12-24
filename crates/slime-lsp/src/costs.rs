//! Use the same structured reports as the CLI, with live document contents.
use crate::json::{parse_json, JsonValue};
use crate::server::{extract_pos, file_uri_to_path, lsp_pos_to_offset, LspServer};
use slime_db::costs::{explain_size, Program};

impl LspServer {
    pub(crate) fn cost_request(
        &self,
        method: &str,
        params: Option<&JsonValue>,
    ) -> Result<JsonValue, String> {
        let params = params.ok_or("missing parameters")?;
        let string = |k| params.get(k).and_then(JsonValue::as_str);
        let target = string("target");
        let text = |uri: &str| {
            self.file_id_for_uri(uri)
                .and_then(|id| self.db().source(id))
        };
        let path = |uri: &str| {
            file_uri_to_path(uri)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| uri.to_owned())
        };
        let result = if method == "slime/explainSize" {
            let source = string("sourceUri").map(|uri| (path(uri), text(uri)));
            explain_size(
                string("binaryPath").ok_or("missing binaryPath")?,
                source.as_ref().map(|(p, t)| (p.as_str(), *t)),
                target,
                true,
            )?
        } else {
            let uri = string("uri").ok_or("missing uri")?;
            let src = text(uri).ok_or("document is not open")?;
            let program = Program::load(&path(uri), Some(src), target.unwrap_or("native"))?;
            if method == "slime/inspectLayout" {
                program.layout(string("typeName").ok_or("missing typeName")?, true)?
            } else {
                let offset = params
                    .get("position")
                    .map(|pos| {
                        let (line, ch) = extract_pos(Some(pos)).ok_or("invalid position")?;
                        lsp_pos_to_offset(src, line, ch)
                            .map(|v| v as u32)
                            .ok_or("position outside document")
                    })
                    .transpose()?;
                program.allocations(string("fnName"), offset, true)?
            }
        };
        parse_json(&result).map_err(|e| e.to_string())
    }
}
