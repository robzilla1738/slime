//! Lower Blood `layer`, `service`, and `provide { ... } { ... }` blocks into
//! deterministic defunctionalized Slime provider enums and marker capabilities,
//! preserving `PoolTasks` / `Tasks.Deterministic` scheduler grant checks.
use super::{safe_ident, BloodCtx, Expr, Stmt};
use crate::blood::ast::{LayerDecl, ServiceDecl};

impl BloodCtx<'_> {
    pub(super) fn index_layer(&mut self, layer: &LayerDecl) {
        self.layers.insert(safe_ident(&layer.name), layer.clone());
        for cap in &layer.provides {
            self.layer_caps
                .entry(cap.clone())
                .or_default()
                .push(safe_ident(&layer.name));
        }
    }

    pub(super) fn index_service(&mut self, svc: &ServiceDecl) {
        self.services.insert(safe_ident(&svc.name), svc.clone());
    }

    pub(super) fn declare_crypto_support(&mut self) {
        self.required
            .insert("std.crypto.Sha256".into(), "_BloodStdSha256".into());
        self.required
            .insert("std.crypto.Sha512".into(), "_BloodStdSha512".into());
        self.required
            .insert("std.crypto.sha256".into(), "_blood_std_sha256".into());
        self.required
            .insert("std.crypto.sha512".into(), "_blood_std_sha512".into());
        self.required.insert(
            "std.crypto.PublicKey32".into(),
            "_BloodStdPublicKey32".into(),
        );
        self.required.insert(
            "std.crypto.Signature64".into(),
            "_BloodStdSignature64".into(),
        );
        self.required.insert(
            "std.crypto.ed25519_public_key_raw".into(),
            "_blood_std_ed25519_pk".into(),
        );
        self.required.insert(
            "std.crypto.ed25519_sign_raw".into(),
            "_blood_std_ed25519_sign".into(),
        );
        self.required.insert(
            "std.crypto.ed25519_verify".into(),
            "_blood_std_ed25519_verify".into(),
        );
        self.required
            .insert("std.crypto.ct_eq_bytes".into(), "_blood_std_ct_eq".into());
        self.declare("crypto_support", include_str!("crypto.slime"));
    }

    pub(super) fn declare_base64_support(&mut self) {
        self.standard_error("std.Malformed");
        self.declare("base64_support", include_str!("base64.slime"));
        if self.compact_text {
            self.declare(
                "base64_push_text",
                "fn _blood_b64_push_text(mut out: _BloodText, src: [u8], len: u64, v: _BloodBase64Variant) {
    let mut tmp: Vec<u8> = Vec.with_capacity(0usize)
    _blood_b64_push(mut tmp, src, len, v)
    out.push_str(str.view_utf8(tmp.as_slice()).unwrap())
}",
            );
        }
        self.declare(
            "base64_push_str",
            "fn _blood_b64_push_str(mut out: String, src: [u8], len: u64, v: _BloodBase64Variant) {
    let mut tmp: Vec<u8> = Vec.with_capacity(0usize)
    _blood_b64_push(mut tmp, src, len, v)
    out.push_str(str.view_utf8(tmp.as_slice()).unwrap())
}",
        );
    }

    pub(super) fn declare_log_support(&mut self) {
        self.declare("blood_log_support", include_str!("blood_log.slime"));
    }

    pub(super) fn emit_crypto_provider_enum(&mut self) {
        if !self.uses_crypto_provider {
            return;
        }
        self.declare_crypto_support();
        self.em.capabilities.insert("Crypto".into());
        let mut variants = vec!["Unaudited".to_owned()];
        let custom_layers: Vec<LayerDecl> = self
            .layers
            .values()
            .filter(|l| {
                l.provides
                    .iter()
                    .any(|p| p == "crypto.Crypto" || p == "Crypto")
            })
            .cloned()
            .collect();
        for l in &custom_layers {
            variants.push(safe_ident(&l.name));
        }
        let mut code = format!(
            "pub capability Crypto {{}}\n@copy\nstruct _BloodCap_Crypto {{}}\n@copy\nenum _BloodCryptoProvider {{\n    {},\n}}\nimpl _BloodCryptoProvider {{\n",
            variants.join(",\n    ")
        );
        let specs: [(&str, &str, &str, &str, &str, &str); 6] = [
            (
                "hmac_sha256",
                ", key: [u8], data: [u8]",
                "key, data",
                "Result<[u8; 32], _BloodCryptoError>",
                "Ok(_blood_hmac_sha256(key, data))",
                "Err(_BloodCryptoError.Unsupported)",
            ),
            (
                "hmac_sha384",
                ", key: [u8], data: [u8]",
                "key, data",
                "Result<[u8; 48], _BloodCryptoError>",
                "Ok(_blood_hmac_sha384(key, data))",
                "Err(_BloodCryptoError.Unsupported)",
            ),
            (
                "hmac_sha512",
                ", key: [u8], data: [u8]",
                "key, data",
                "Result<[u8; 64], _BloodCryptoError>",
                "Ok(_blood_hmac_sha512(key, data))",
                "Err(_BloodCryptoError.Unsupported)",
            ),
            (
                "ed25519_public_key",
                ", seed: [u8]",
                "seed",
                "Result<[u8; 32], _BloodCryptoError>",
                "_blood_ed25519_public_key(seed)",
                "Err(_BloodCryptoError.Unsupported)",
            ),
            (
                "ed25519_sign",
                ", seed: [u8], msg: [u8]",
                "seed, msg",
                "Result<[u8; 64], _BloodCryptoError>",
                "_blood_ed25519_sign(seed, msg)",
                "Err(_BloodCryptoError.Unsupported)",
            ),
            (
                "ed25519_verify",
                ", pk: [u8; 32], msg: [u8], sig: [u8; 64]",
                "pk, msg, sig",
                "bool",
                "_blood_ed25519_verify(pk, msg, sig)",
                "false",
            ),
        ];
        for (method, sig, arg_names, ret, default_body, missing_body) in specs {
            let mut arms = vec![format!(".Unaudited => {{ {default_body} }}")];
            for l in &custom_layers {
                let v = safe_ident(&l.name);
                if let Some(helper) = self.crypto_layer_fns.get(&(v.clone(), method.to_owned())) {
                    arms.push(format!(".{v} => {{ {helper}({arg_names}) }}"));
                } else {
                    self.em.diag(
                        "M_BLOOD_LAYER",
                        l.line,
                        format!(
                            "crypto.Crypto layer `{}` does not provide `{method}`; refusing fallback to Unaudited",
                            l.name
                        ),
                    );
                    arms.push(format!(".{v} => {{ {missing_body} }}"));
                }
            }
            code.push_str(&format!(
                "    fn {method}(self{sig}) -> {ret} {{\n        match self {{\n            {},\n        }}\n    }}\n",
                arms.join(",\n            ")
            ));
        }
        code.push('}');
        self.declare("crypto_provider", &code);
    }

    pub(super) fn is_direct_crypto_result(&self, expr: &Expr) -> bool {
        let Expr::Call { callee, .. } = expr else {
            return false;
        };
        self.current_failure.as_deref() == Some("_BloodCryptoError")
            && matches!(
                super::intrinsics::path(callee).as_deref(),
                Some(
                    "crypto.Crypto.hmac_sha256"
                        | "crypto.Crypto.hmac_sha384"
                        | "crypto.Crypto.hmac_sha512"
                        | "crypto.Crypto.ed25519_public_key"
                        | "crypto.Crypto.ed25519_sign"
                        | "crypto.hmac.sha256"
                        | "crypto.hmac.sha384"
                        | "crypto.hmac.sha512"
                )
            )
    }

    pub(super) fn emit_layer_item(&mut self, layer: &LayerDecl) {
        self.index_layer(layer);
        self.em.flush_comments_before(layer.line);
        // Crypto layers compile each implemented method into a real helper called by `_BloodCryptoProvider`.
        if layer
            .provides
            .iter()
            .any(|p| p == "crypto.Crypto" || p == "Crypto")
        {
            self.uses_crypto_provider = true;
            let lname = safe_ident(&layer.name);
            for m in &layer.methods {
                if !matches!(
                    m.name.as_str(),
                    "hmac_sha256"
                        | "hmac_sha384"
                        | "hmac_sha512"
                        | "ed25519_public_key"
                        | "ed25519_sign"
                        | "ed25519_verify"
                ) {
                    continue;
                }
                if m.body.is_some() {
                    let mut f = m.clone();
                    let helper = format!("_blood_layer_{lname}_{}", safe_ident(&m.name));
                    f.name = helper.clone();
                    f.is_pub = false;
                    f.needs.clear();
                    self.emit_fn(&f, None);
                    self.crypto_layer_fns
                        .insert((lname.clone(), m.name.clone()), helper);
                }
            }
            return;
        }
        // Emit a typed struct representing the layer's parameters and methods so
        // callers and `provide` blocks remain checkable without dropping logic.
        let name = safe_ident(&layer.name);
        let vis = if layer.is_pub { "pub " } else { "" };
        let mut fields = Vec::new();
        for p in &layer.params {
            let ty = p
                .ty
                .as_ref()
                .map(|t| self.owned_type(t))
                .unwrap_or_else(|| "_BloodUnit".into());
            fields.push(format!("{}: {}", safe_ident(&p.name), ty));
        }
        if fields.is_empty() {
            self.em.writeln(&format!("@copy\n{vis}struct {name} {{}}"));
        } else {
            self.em
                .writeln(&format!("{vis}struct {name} {{ {} }}", fields.join(", ")));
        }
        self.em.writeln(&format!("// blood layer {name}: {}", layer.provides.join(", ")));
        if !layer.methods.is_empty() {
            self.em.writeln(&format!("impl {name} {{"));
            self.em.indent += 1;
            let mut scope = std::collections::BTreeMap::new();
            for p in &layer.params {
                if let Some(t) = &p.ty {
                    scope.insert(safe_ident(&p.name), self.owned_type(t));
                }
            }
            self.local_types.push(scope);
            for m in &layer.methods {
                let mut f = m.clone();
                f.is_pub = true;
                self.emit_fn(&f, Some(&name));
            }
            self.local_types.pop();
            self.em.indent -= 1;
            self.em.writeln("}");
        }
        self.em.writeln("");
    }

    pub(super) fn emit_service_item(&mut self, svc: &ServiceDecl) {
        self.index_service(svc);
        self.em.flush_comments_before(svc.line);
        let name = safe_ident(&svc.name);
        self.em
            .writeln(&format!("pub capability {name} {{}}"));
        self.em
            .writeln(&format!("@copy\nstruct _BloodCap_{name} {{}}"));
        self.em.writeln("");
    }

    pub(super) fn render_provide(
        &mut self,
        providers: &[(String, Vec<Expr>)],
        body: &[Stmt],
        line: usize,
        expected_ty: Option<&str>,
    ) -> String {
        let mut has_pool = false;
        let mut crypto_choice: Option<String> = None;
        let mut caps_with = Vec::new();
        for (name, _args) in providers {
            if matches!(
                name.as_str(),
                "std.tasks.PoolTasks" | "std.tasks.Tasks.Deterministic"
            ) {
                let (regular, testing) = self.scheduler_grant;
                if !regular && !(testing && self.in_test_body) {
                    self.em.diag(
                        "M_BLOOD_SCHEDULER",
                        line,
                        "PoolTasks requires .Scheduler in package.blood",
                    );
                    return "_blood_missing_scheduler_grant()".into();
                }
                self.task_scope();
                has_pool = true;
                caps_with.push("Tasks: _BloodPool {}".to_owned());
            } else if name == "crypto.Unaudited" {
                self.uses_crypto_provider = true;
                crypto_choice = Some("_BloodCryptoProvider.Unaudited".into());
                caps_with.push("Crypto: _BloodCap_Crypto {}".to_owned());
            } else if self.layers.get(&safe_ident(name)).is_some_and(|l| {
                l.provides
                    .iter()
                    .any(|p| p == "crypto.Crypto" || p == "Crypto")
            }) {
                self.uses_crypto_provider = true;
                crypto_choice = Some(format!("_BloodCryptoProvider.{}", safe_ident(name)));
                caps_with.push("Crypto: _BloodCap_Crypto {}".to_owned());
            }
        }
        let outer_pool = self.pool_in_scope;
        if has_pool {
            self.pool_in_scope = true;
        }
        let outer_crypto = self.active_crypto_provider.clone();
        if let Some(choice) = crypto_choice {
            self.active_crypto_provider = Some(choice);
        }
        let inner = self.render_block_with_type(body, expected_ty);
        self.pool_in_scope = outer_pool;
        self.active_crypto_provider = outer_crypto;
        if caps_with.is_empty() {
            format!("{{ {inner} }}")
        } else {
            format!("with {{ {} }} {{ {inner} }}", caps_with.join(", "))
        }
    }

    pub(super) fn calls_crypto_fn(&self, callee: &Expr) -> bool {
        if self.crypto_fns.is_empty() {
            return false;
        }
        let name = match callee {
            Expr::Ident(name, _) if self.lookup_type(name).is_none() => safe_ident(name),
            Expr::Field(base, method, _) => {
                if let Some(p) = super::intrinsics::path(base) {
                    if self.crypto_fns.contains(&safe_ident(&format!("{p}.{method}"))) {
                        return true;
                    }
                    let leaf = p.rsplit('.').next().unwrap_or(&p);
                    if self.crypto_fns.contains(&safe_ident(&format!("{leaf}.{method}"))) {
                        return true;
                    }
                }
                if let Some(ty) = self.infer_expr_type(base) {
                    safe_ident(&format!("{ty}.{method}"))
                } else {
                    return false;
                }
            }
            _ => return false,
        };
        self.crypto_fns.contains(&name)
    }
}
