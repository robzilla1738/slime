//! Span- and whitespace-independent signature vs body hashing for HIR definitions.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use slime_hir::{
    BuiltinSym, DefHash, DefId, Hasher, HirBlock, HirCallArg, HirConst, HirEnum,
    HirEnumPatPayload, HirExpr, HirExprKind, HirField, HirFn, HirGenericParam, HirMatchArm,
    HirModule, HirParam, HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirStruct,
    HirStructPatField, HirTest, HirType, HirTypeAlias, HirTypeKind, HirVariant, HirVariantKind,
    Resolution, ValidatedAttrs,
};
use slime_pkg::TargetKind;
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, Literal, ParamMode, UnaryOp, Visibility};

/// Separate signature and body content hashes for a single top-level item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefFingerprint {
    /// Logical definition name (functions, structs, enums, traits, consts, aliases, tests).
    pub sig_hash: DefHash,
    /// Body / implementation content hash (identical to `sig_hash` for body-less declarations).
    pub body_hash: DefHash,
}

/// Complete deterministic fingerprint table for one lowered [`HirModule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFingerprints {
    /// Map from canonical definition key (e.g., `fn:step_arena`, `struct:Particle`) to hashes.
    pub defs: BTreeMap<String, DefFingerprint>,
    /// Generic parameter and constraint hashes, independent of the body.
    pub generics: BTreeMap<String, DefHash>,
    /// Capability and allocation contracts of functions and tests.
    pub effects: BTreeMap<String, DefHash>,
    /// Fine-grained struct/enum projection hashes (`struct_meta:`, `struct_shape:`,
    /// `field:S.f`, `enum_meta:`, `enum_variants:`, `variant:E.V`).
    pub projections: BTreeMap<String, DefHash>,
    /// Module attributes, imports and implementation context.
    pub config: DefHash,
    /// Combined semantic hash across every definition and module attribute.
    pub combined_hash: DefHash,
    /// Order-independent accumulators enabling O(1) `combined_hash` updates.
    def_acc_sum: u64,
    def_acc_xor: u64,
}

impl FileFingerprints {
    /// Empty placeholder used during in-place moves.
    pub(crate) fn empty() -> Self {
        Self {
            defs: BTreeMap::new(),
            generics: BTreeMap::new(),
            effects: BTreeMap::new(),
            projections: BTreeMap::new(),
            config: DefHash(0),
            combined_hash: DefHash(0),
            def_acc_sum: 0,
            def_acc_xor: 0,
        }
    }

    /// Recomputes order-independent `combined_hash` accumulators after subset updates.
    pub(crate) fn recompute_combined(&mut self) {
        let mut sum = 0u64;
        let mut xor = 0u64;
        for (k, fp) in &self.defs {
            let (a, b) = def_entry_mix(k, *fp);
            sum = sum.wrapping_add(a);
            xor ^= b;
        }
        self.def_acc_sum = sum;
        self.def_acc_xor = xor;
        self.combined_hash = combine_hash(self.config, self.defs.len(), sum, xor);
    }

    /// Returns projection keys that were added, removed, or changed between `self` and `next`.
    pub fn diff_projections(&self, next: &Self) -> BTreeSet<String> {
        let mut changed = BTreeSet::new();
        let mut old = self.projections.iter().peekable();
        for (k, v) in &next.projections {
            while let Some((rk, _)) = old.next_if(|(ok, _)| *ok < k) {
                changed.insert(rk.clone());
            }
            match old.next_if(|(ok, _)| *ok == k) {
                Some((_, ov)) if ov == v => {}
                _ => {
                    changed.insert(k.clone());
                }
            }
        }
        for (rk, _) in old {
            changed.insert(rk.clone());
        }
        changed
    }
}

fn def_entry_mix(key: &str, dfp: DefFingerprint) -> (u64, u64) {
    let mut h1 = Hasher::new();
    h1.write_str(key);
    h1.write_u64(dfp.sig_hash.0);
    h1.write_u64(dfp.body_hash.0);
    let a = h1.finish().0;
    let b = a
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .rotate_left(27)
        ^ dfp.sig_hash.0.rotate_left(13)
        ^ dfp.body_hash.0.rotate_right(7);
    (a, b)
}

fn combine_hash(config: DefHash, count: usize, sum: u64, xor: u64) -> DefHash {
    let mut h = Hasher::new();
    h.write_u64(config.0);
    h.write_u64(count as u64);
    h.write_u64(sum);
    h.write_u64(xor);
    h.finish()
}

/// Changed keys and undo records produced by an in-place fingerprint update.
pub(crate) struct FingerprintDiff {
    pub changed_sigs: BTreeSet<String>,
    pub changed_bodies: BTreeSet<String>,
    pub changed_projections: BTreeSet<String>,
    pub changed_generics: Vec<String>,
    pub changed_effects: Vec<String>,
    prev_combined: DefHash,
    prev_acc_sum: u64,
    prev_acc_xor: u64,
    prev_defs: Vec<(String, Option<DefFingerprint>)>,
    prev_projections: Vec<(String, Option<DefHash>)>,
    prev_generics: Vec<(String, Option<DefHash>)>,
    prev_effects: Vec<(String, Option<DefHash>)>,
}

impl FingerprintDiff {
    /// Reconstructs the pre-update [`FileFingerprints`] when saving a recovery snapshot.
    pub(crate) fn restore_previous(&self, current: &FileFingerprints) -> FileFingerprints {
        let mut prev = current.clone();
        prev.combined_hash = self.prev_combined;
        prev.def_acc_sum = self.prev_acc_sum;
        prev.def_acc_xor = self.prev_acc_xor;
        for (k, v) in &self.prev_defs {
            match v {
                Some(dfp) => {
                    prev.defs.insert(k.clone(), *dfp);
                }
                None => {
                    prev.defs.remove(k);
                }
            }
        }
        for (k, v) in &self.prev_projections {
            match v {
                Some(h) => {
                    prev.projections.insert(k.clone(), *h);
                }
                None => {
                    prev.projections.remove(k);
                }
            }
        }
        for (k, v) in &self.prev_generics {
            match v {
                Some(h) => {
                    prev.generics.insert(k.clone(), *h);
                }
                None => {
                    prev.generics.remove(k);
                }
            }
        }
        for (k, v) in &self.prev_effects {
            match v {
                Some(h) => {
                    prev.effects.insert(k.clone(), *h);
                }
                None => {
                    prev.effects.remove(k);
                }
            }
        }
        prev
    }
}

/// Hashes only the specified definitions against `hir` without cloning `hir.defs`.
pub(crate) fn compute_def_fingerprints_subset(
    hir: &HirModule,
    def_ids: &[DefId],
) -> FileFingerprints {
    let mut fp = FileFingerprints::empty();
    for &did in def_ids {
        if let Some(s) = hir.structs.get(&did) {
            let mut h = Hasher::new();
            h.write_str("struct");
            h.write_str(&s.name);
            hash_attrs(&mut h, &s.attrs);
            if let Some(info) = hir.def(s.def_id) {
                hash_vis(&mut h, info.vis);
            }
            hash_generics(&mut h, &s.generics);
            hash_fields(&mut h, hir, &s.fields);
            let sig_hash = h.finish();
            record_struct_projections(&mut fp.projections, hir, s);
            fp.defs.insert(
                format!("struct:{}", s.name),
                DefFingerprint {
                    sig_hash,
                    body_hash: sig_hash,
                },
            );
        } else if let Some(e) = hir.enums.get(&did) {
            let mut h = Hasher::new();
            h.write_str("enum");
            h.write_str(&e.name);
            hash_attrs(&mut h, &e.attrs);
            if let Some(info) = hir.def(e.def_id) {
                hash_vis(&mut h, info.vis);
            }
            hash_generics(&mut h, &e.generics);
            h.write_u64(e.variants.len() as u64);
            for v in &e.variants {
                hash_variant(&mut h, hir, v);
            }
            let sig_hash = h.finish();
            record_enum_projections(&mut fp.projections, hir, e);
            fp.defs.insert(
                format!("enum:{}", e.name),
                DefFingerprint {
                    sig_hash,
                    body_hash: sig_hash,
                },
            );
        } else if let Some(f) = hir.fns.get(&did) {
            let key = fn_key(hir, f);
            let (dfp, eff, gen) = hash_fn_entry(hir, f);
            if let Some(g) = gen {
                fp.generics.insert(key.clone(), g);
            }
            fp.effects.insert(key.clone(), eff);
            fp.defs.insert(key, dfp);
        }
    }
    fp
}

/// Computes separate signature and body hashes for every definition in `hir`.
///
/// Whitespace, comments, and byte spans are completely excluded so formatting-only
/// edits produce identical fingerprints.
pub fn compute_def_fingerprints(hir: &HirModule) -> FileFingerprints {
    compute_def_fingerprints_reusing(hir, "", None)
}

fn compute_config_hash(hir: &HirModule) -> (Hasher, DefHash) {
    let mut ch = Hasher::new();
    ch.write_str(hir.edition.as_str());
    let mut editions: Vec<_> = hir.source_editions.iter().collect();
    editions.sort_unstable_by_key(|(file, _)| file.0);
    for (file, edition) in editions {
        ch.write_u64(u64::from(file.0));
        ch.write_str(edition.as_str());
    }
    hash_attrs(&mut ch, &hir.attrs);
    for import in &hir.imports {
        ch.write_u64(import.path.len() as u64);
        for segment in &import.path {
            ch.write_str(segment);
        }
        ch.write_bool(import.is_glob);
        ch.write_u64(import.items.len() as u64);
        for item in &import.items {
            ch.write_str(item);
        }
    }
    for imp in &hir.impls {
        hash_generics(&mut ch, &imp.generics);
        hash_type(&mut ch, hir, &imp.target);
        ch.write_u64(imp.trait_id.map_or(u64::MAX, |id| u64::from(id.0)));
    }
    for info in &hir.defs {
        if matches!(info.kind, slime_hir::DefKind::Capability | slime_hir::DefKind::Mod) {
            ch.write_str(&info.name);
            ch.write_u64(info.hash.0);
        }
    }
    let config = ch.clone().finish();
    (ch, config)
}

fn fn_source_unchanged(
    old_hir: &HirModule,
    old_text: &str,
    new_text: &str,
    id: DefId,
    f: &HirFn,
) -> bool {
    let Some(old_f) = old_hir.fns.get(&id) else {
        return false;
    };
    if old_f.owner != f.owner
        || old_f.trait_id != f.trait_id
        || old_f.vis != f.vis
        || old_f.name != f.name
        || old_f.span.is_empty()
    {
        return false;
    }
    let old_slice = old_text.get(old_f.span.start as usize..old_f.span.end as usize);
    let new_slice = new_text.get(f.span.start as usize..f.span.end as usize);
    old_slice.is_some() && old_slice == new_slice
}

fn hash_fn_entry(hir: &HirModule, f: &HirFn) -> (DefFingerprint, DefHash, Option<DefHash>) {
    let gen = (!f.generics.is_empty()).then(|| {
        let mut h = Hasher::new();
        hash_generics(&mut h, &f.generics);
        h.finish()
    });
    let eff = effect_hash(&f.needs, f.attrs.is_no_alloc);
    let sig_hash = hash_fn_sig(hir, f);
    let body_hash = match &f.body {
        Some(b) => {
            let mut bh = Hasher::new();
            bh.write_str("body");
            hash_block(&mut bh, hir, b);
            bh.finish()
        }
        None => DefHash(0),
    };
    (DefFingerprint { sig_hash, body_hash }, eff, gen)
}

/// Updates `fp` in place using the exact `changed_defs` reported by
/// `slime_hir::relower_module` when `same_bindings` holds.
/// When `config_unchanged` is true (only `fn`/`test` items replaced with same
/// bindings), skips the O(N) `compute_config_hash` scan and updates
/// `combined_hash` in O(|changed_defs|).
pub(crate) fn update_def_fingerprints_for_changed(
    fp: &mut FileFingerprints,
    hir: &HirModule,
    changed_defs: &[DefId],
    config_unchanged: bool,
) -> Option<FingerprintDiff> {
    if fp.effects.len() != hir.fns.len() + hir.tests.len() {
        return None;
    }
    if !config_unchanged {
        let (_, config) = compute_config_hash(hir);
        if fp.config != config {
            return None;
        }
    }
    let prev_combined = fp.combined_hash;
    let prev_acc_sum = fp.def_acc_sum;
    let prev_acc_xor = fp.def_acc_xor;
    let mut changed_sigs = BTreeSet::new();
    let mut changed_bodies = BTreeSet::new();
    let mut changed_generics = Vec::new();
    let mut changed_effects = Vec::new();
    let mut prev_defs = Vec::new();
    let mut prev_generics = Vec::new();
    let mut prev_effects = Vec::new();

    for &def_id in changed_defs {
        if let Some(f) = hir.fns.get(&def_id) {
            let key = fn_key(hir, f);
            let (next, eff, gen) = hash_fn_entry(hir, f);
            match (fp.generics.get(&key).copied(), gen) {
                (a, b) if a == b => {}
                (old_val, Some(val)) => {
                    prev_generics.push((key.clone(), old_val));
                    fp.generics.insert(key.clone(), val);
                    changed_generics.push(key.clone());
                }
                (old_val @ Some(_), None) => {
                    prev_generics.push((key.clone(), old_val));
                    fp.generics.remove(&key);
                    changed_generics.push(key.clone());
                }
                (None, None) => {}
            }
            match fp.effects.get(&key).copied() {
                Some(old_eff) if old_eff == eff => {}
                old_val => {
                    prev_effects.push((key.clone(), old_val));
                    fp.effects.insert(key.clone(), eff);
                    changed_effects.push(key.clone());
                }
            }
            match fp.defs.get_mut(&key) {
                Some(slot) if *slot == next => {}
                Some(slot) => {
                    let old_dfp = *slot;
                    let (oa, ob) = def_entry_mix(&key, old_dfp);
                    let (na, nb) = def_entry_mix(&key, next);
                    fp.def_acc_sum = fp.def_acc_sum.wrapping_sub(oa).wrapping_add(na);
                    fp.def_acc_xor ^= ob ^ nb;
                    prev_defs.push((key.clone(), Some(old_dfp)));
                    if old_dfp.sig_hash == next.sig_hash {
                        changed_bodies.insert(key);
                    } else {
                        changed_sigs.insert(key);
                    }
                    *slot = next;
                }
                None => {
                    let (na, nb) = def_entry_mix(&key, next);
                    fp.def_acc_sum = fp.def_acc_sum.wrapping_add(na);
                    fp.def_acc_xor ^= nb;
                    prev_defs.push((key.clone(), None));
                    fp.defs.insert(key.clone(), next);
                    changed_sigs.insert(key);
                }
            }
        } else {
            let t = hir.tests.iter().find(|t| t.def_id == def_id)?;
            let key = format!("test:{}", t.name);
            let eff = effect_hash(&t.needs, false);
            match fp.effects.get(&key).copied() {
                Some(old_eff) if old_eff == eff => {}
                old_val => {
                    prev_effects.push((key.clone(), old_val));
                    fp.effects.insert(key.clone(), eff);
                    changed_effects.push(key.clone());
                }
            }
            let (sig_hash, body_hash) = hash_test(hir, t);
            let next = DefFingerprint { sig_hash, body_hash };
            match fp.defs.get_mut(&key) {
                Some(slot) if *slot == next => {}
                Some(slot) => {
                    let old_dfp = *slot;
                    let (oa, ob) = def_entry_mix(&key, old_dfp);
                    let (na, nb) = def_entry_mix(&key, next);
                    fp.def_acc_sum = fp.def_acc_sum.wrapping_sub(oa).wrapping_add(na);
                    fp.def_acc_xor ^= ob ^ nb;
                    prev_defs.push((key.clone(), Some(old_dfp)));
                    if old_dfp.sig_hash == next.sig_hash {
                        changed_bodies.insert(key);
                    } else {
                        changed_sigs.insert(key);
                    }
                    *slot = next;
                }
                None => {
                    let (na, nb) = def_entry_mix(&key, next);
                    fp.def_acc_sum = fp.def_acc_sum.wrapping_add(na);
                    fp.def_acc_xor ^= nb;
                    prev_defs.push((key.clone(), None));
                    fp.defs.insert(key.clone(), next);
                    changed_sigs.insert(key);
                }
            }
        }
    }
    changed_generics.sort();
    changed_effects.sort();
    fp.combined_hash = combine_hash(fp.config, fp.defs.len(), fp.def_acc_sum, fp.def_acc_xor);
    Some(FingerprintDiff {
        changed_sigs,
        changed_bodies,
        changed_projections: BTreeSet::new(),
        changed_generics,
        changed_effects,
        prev_combined,
        prev_acc_sum,
        prev_acc_xor,
        prev_defs,
        prev_projections: Vec::new(),
        prev_generics,
        prev_effects,
    })
}

/// Updates `fp` in place when `same_bind` holds and module configuration matches,
/// skipping hashing and map allocations for byte-identical functions.
pub(crate) fn update_def_fingerprints_in_place(
    fp: &mut FileFingerprints,
    old_hir: &HirModule,
    old_text: &str,
    hir: &HirModule,
    text: &str,
) -> Option<FingerprintDiff> {
    if text.is_empty()
        || old_hir.fns.len() != hir.fns.len()
        || old_hir.tests.len() != hir.tests.len()
        || fp.effects.len() != old_hir.fns.len() + old_hir.tests.len()
    {
        return None;
    }
    let (_, config) = compute_config_hash(hir);
    if fp.config != config {
        return None;
    }
    let prev_combined = fp.combined_hash;
    let prev_acc_sum = fp.def_acc_sum;
    let prev_acc_xor = fp.def_acc_xor;
    let mut changed_sigs = BTreeSet::new();
    let mut changed_bodies = BTreeSet::new();
    let mut changed_projections = BTreeSet::new();
    let mut changed_generics = Vec::new();
    let mut changed_effects = Vec::new();
    let mut prev_defs = Vec::new();
    let mut prev_projections = Vec::new();
    let mut prev_generics = Vec::new();
    let mut prev_effects = Vec::new();

    let mut record_def = |fp: &mut FileFingerprints, key: String, next: DefFingerprint| {
        match fp.defs.get_mut(&key) {
            Some(slot) if *slot == next => {}
            Some(slot) => {
                let old_dfp = *slot;
                let (oa, ob) = def_entry_mix(&key, old_dfp);
                let (na, nb) = def_entry_mix(&key, next);
                fp.def_acc_sum = fp.def_acc_sum.wrapping_sub(oa).wrapping_add(na);
                fp.def_acc_xor ^= ob ^ nb;
                prev_defs.push((key.clone(), Some(old_dfp)));
                if old_dfp.sig_hash == next.sig_hash {
                    changed_bodies.insert(key);
                } else {
                    changed_sigs.insert(key);
                }
                *slot = next;
            }
            None => {
                let (na, nb) = def_entry_mix(&key, next);
                fp.def_acc_sum = fp.def_acc_sum.wrapping_add(na);
                fp.def_acc_xor ^= nb;
                prev_defs.push((key.clone(), None));
                fp.defs.insert(key.clone(), next);
                changed_sigs.insert(key);
            }
        }
    };
    let record_opt_hash =
        |map: &mut BTreeMap<String, DefHash>,
         changed: &mut Vec<String>,
         prev_log: &mut Vec<(String, Option<DefHash>)>,
         key: &str,
         next: Option<DefHash>| {
            match (map.get(key).copied(), next) {
                (a, b) if a == b => {}
                (old_val, Some(val)) => {
                    prev_log.push((key.to_owned(), old_val));
                    map.insert(key.to_owned(), val);
                    changed.push(key.to_owned());
                }
                (old_val @ Some(_), None) => {
                    prev_log.push((key.to_owned(), old_val));
                    map.remove(key);
                    changed.push(key.to_owned());
                }
                (None, None) => {}
            }
        };

    // Rebuild the projection map from the current declarations. Appending
    // to the old map hides removed field and variant keys from the diff,
    // leaving users of those keys with stale checked bodies.
    let prev_proj_snapshot = std::mem::take(&mut fp.projections);
    for s in hir.structs.values() {
        let mut h = Hasher::new();
        h.write_str("struct");
        h.write_str(&s.name);
        hash_attrs(&mut h, &s.attrs);
        let key = format!("struct:{}", s.name);
        let gen = (!s.generics.is_empty()).then(|| {
            let mut gh = Hasher::new();
            hash_generics(&mut gh, &s.generics);
            gh.finish()
        });
        record_opt_hash(&mut fp.generics, &mut changed_generics, &mut prev_generics, &key, gen);
        if let Some(info) = hir.def(s.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &s.generics);
        hash_fields(&mut h, hir, &s.fields);
        let sig_hash = h.finish();
        record_struct_projections(&mut fp.projections, hir, s);
        record_def(fp, key, DefFingerprint { sig_hash, body_hash: sig_hash });
    }
    for e in hir.enums.values() {
        let mut h = Hasher::new();
        h.write_str("enum");
        h.write_str(&e.name);
        hash_attrs(&mut h, &e.attrs);
        let key = format!("enum:{}", e.name);
        let gen = (!e.generics.is_empty()).then(|| {
            let mut gh = Hasher::new();
            hash_generics(&mut gh, &e.generics);
            gh.finish()
        });
        record_opt_hash(&mut fp.generics, &mut changed_generics, &mut prev_generics, &key, gen);
        if let Some(info) = hir.def(e.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &e.generics);
        h.write_u64(e.variants.len() as u64);
        for v in &e.variants {
            h.write_str(&v.name);
            match &v.kind {
                HirVariantKind::Unit => h.write_u64(0),
                HirVariantKind::Tuple(tys) => {
                    h.write_u64(1);
                    h.write_u64(tys.len() as u64);
                    for t in tys {
                        hash_type(&mut h, hir, t);
                    }
                }
                HirVariantKind::Struct(fields) => {
                    h.write_u64(2);
                    hash_fields(&mut h, hir, fields);
                }
            }
        }
        let sig_hash = h.finish();
        record_enum_projections(&mut fp.projections, hir, e);
        record_def(fp, key, DefFingerprint { sig_hash, body_hash: sig_hash });
    }
    for (&id, f) in &hir.fns {
        if fn_source_unchanged(old_hir, old_text, text, id, f) {
            continue;
        }
        let key = fn_key(hir, f);
        let (next, eff, gen) = hash_fn_entry(hir, f);
        record_opt_hash(&mut fp.generics, &mut changed_generics, &mut prev_generics, &key, gen);
        record_opt_hash(&mut fp.effects, &mut changed_effects, &mut prev_effects, &key, Some(eff));
        record_def(fp, key, next);
    }
    for t in hir.traits.values() {
        let mut h = Hasher::new();
        h.write_str("trait");
        h.write_str(&t.name);
        let key = format!("trait:{}", t.name);
        let gen = (!t.generics.is_empty()).then(|| {
            let mut gh = Hasher::new();
            hash_generics(&mut gh, &t.generics);
            gh.finish()
        });
        record_opt_hash(&mut fp.generics, &mut changed_generics, &mut prev_generics, &key, gen);
        if let Some(info) = hir.def(t.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &t.generics);
        h.write_u64(t.methods.len() as u64);
        for mid in &t.methods {
            if let Some(m) = hir.fns.get(mid) {
                h.write_u64(hash_fn_sig(hir, m).0);
            }
        }
        let sig_hash = h.finish();
        record_def(fp, key, DefFingerprint { sig_hash, body_hash: sig_hash });
    }
    for ta in hir.type_aliases.values() {
        let key = format!("type:{}", ta.name);
        let gen = (!ta.generics.is_empty()).then(|| {
            let mut gh = Hasher::new();
            hash_generics(&mut gh, &ta.generics);
            gh.finish()
        });
        record_opt_hash(&mut fp.generics, &mut changed_generics, &mut prev_generics, &key, gen);
        let sig_hash = hash_type_alias(hir, ta);
        record_def(fp, key, DefFingerprint { sig_hash, body_hash: sig_hash });
    }
    for c in hir.consts.values() {
        let key = format!("const:{}", c.name);
        let (sig_hash, body_hash) = hash_const(hir, c);
        record_def(fp, key, DefFingerprint { sig_hash, body_hash });
    }
    for t in &hir.tests {
        let key = format!("test:{}", t.name);
        let eff = effect_hash(&t.needs, false);
        record_opt_hash(&mut fp.effects, &mut changed_effects, &mut prev_effects, &key, Some(eff));
        let (sig_hash, body_hash) = hash_test(hir, t);
        record_def(fp, key, DefFingerprint { sig_hash, body_hash });
    }
    if !prev_proj_snapshot.is_empty() || !fp.projections.is_empty() {
        let mut oit = prev_proj_snapshot.iter().peekable();
        for (k, v) in &fp.projections {
            while let Some((rk, rv)) = oit.next_if(|(ok, _)| *ok < k) {
                changed_projections.insert(rk.clone());
                prev_projections.push((rk.clone(), Some(*rv)));
            }
            match oit.next_if(|(ok, _)| *ok == k) {
                Some((_, ov)) if ov == v => {}
                Some((_, ov)) => {
                    changed_projections.insert(k.clone());
                    prev_projections.push((k.clone(), Some(*ov)));
                }
                None => {
                    changed_projections.insert(k.clone());
                    prev_projections.push((k.clone(), None));
                }
            }
        }
        for (rk, rv) in oit {
            changed_projections.insert(rk.clone());
            prev_projections.push((rk.clone(), Some(*rv)));
        }
    }
    changed_generics.sort();
    changed_effects.sort();
    fp.combined_hash = combine_hash(fp.config, fp.defs.len(), fp.def_acc_sum, fp.def_acc_xor);
    Some(FingerprintDiff {
        changed_sigs,
        changed_bodies,
        changed_projections,
        changed_generics,
        changed_effects,
        prev_combined,
        prev_acc_sum,
        prev_acc_xor,
        prev_defs,
        prev_projections,
        prev_generics,
        prev_effects,
    })
}

/// Reuses cached per-function fingerprints when `old` has the same bindings,
/// matching module configuration, and byte-identical function source slices.
pub(crate) fn compute_def_fingerprints_reusing(
    hir: &HirModule,
    text: &str,
    old: Option<(&HirModule, &str, &FileFingerprints, bool)>,
) -> FileFingerprints {
    let mut defs = BTreeMap::new();
    let mut generics = BTreeMap::new();
    let mut effects = BTreeMap::new();
    let mut projections = BTreeMap::new();
    let record_generics =
        |generics: &mut BTreeMap<String, DefHash>, key: String, params: &[HirGenericParam]| {
            if !params.is_empty() {
                let mut h = Hasher::new();
                hash_generics(&mut h, params);
                generics.insert(key, h.finish());
            }
        };

    for s in hir.structs.values() {
        let mut h = Hasher::new();
        h.write_str("struct");
        h.write_str(&s.name);
        hash_attrs(&mut h, &s.attrs);
        record_generics(&mut generics, format!("struct:{}", s.name), &s.generics);
        if let Some(info) = hir.def(s.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &s.generics);
        hash_fields(&mut h, hir, &s.fields);
        let sig_hash = h.finish();
        record_struct_projections(&mut projections, hir, s);
        defs.insert(
            format!("struct:{}", s.name),
            DefFingerprint {
                sig_hash,
                body_hash: sig_hash,
            },
        );
    }

    for e in hir.enums.values() {
        let mut h = Hasher::new();
        h.write_str("enum");
        h.write_str(&e.name);
        hash_attrs(&mut h, &e.attrs);
        record_generics(&mut generics, format!("enum:{}", e.name), &e.generics);
        if let Some(info) = hir.def(e.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &e.generics);
        h.write_u64(e.variants.len() as u64);
        for v in &e.variants {
            h.write_str(&v.name);
            match &v.kind {
                HirVariantKind::Unit => h.write_u64(0),
                HirVariantKind::Tuple(tys) => {
                    h.write_u64(1);
                    h.write_u64(tys.len() as u64);
                    for t in tys {
                        hash_type(&mut h, hir, t);
                    }
                }
                HirVariantKind::Struct(fields) => {
                    h.write_u64(2);
                    hash_fields(&mut h, hir, fields);
                }
            }
        }
        let sig_hash = h.finish();
        record_enum_projections(&mut projections, hir, e);
        defs.insert(
            format!("enum:{}", e.name),
            DefFingerprint {
                sig_hash,
                body_hash: sig_hash,
            },
        );
    }

    let (_, config) = compute_config_hash(hir);
    let can_reuse_fns = old
        .filter(|(_, _, prev_fp, same)| *same && prev_fp.config == config && !text.is_empty());

    for (id, f) in &hir.fns {
        let key = fn_key(hir, f);
        if let Some((old_hir, old_text, old_fp, _)) = can_reuse_fns {
            if fn_source_unchanged(old_hir, old_text, text, *id, f) {
                if let (Some(&dfp), Some(&eff)) =
                    (old_fp.defs.get(&key), old_fp.effects.get(&key))
                {
                    defs.insert(key.clone(), dfp);
                    effects.insert(key.clone(), eff);
                    if let Some(&gen) = old_fp.generics.get(&key) {
                        generics.insert(key, gen);
                    }
                    continue;
                }
            }
        }
        let (dfp, eff, gen) = hash_fn_entry(hir, f);
        if let Some(g) = gen {
            generics.insert(key.clone(), g);
        }
        effects.insert(key.clone(), eff);
        defs.insert(key, dfp);
    }

    for t in hir.traits.values() {
        let mut h = Hasher::new();
        h.write_str("trait");
        h.write_str(&t.name);
        record_generics(&mut generics, format!("trait:{}", t.name), &t.generics);
        if let Some(info) = hir.def(t.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &t.generics);
        h.write_u64(t.methods.len() as u64);
        for mid in &t.methods {
            if let Some(m) = hir.fns.get(mid) {
                h.write_u64(hash_fn_sig(hir, m).0);
            }
        }
        let sig_hash = h.finish();
        defs.insert(
            format!("trait:{}", t.name),
            DefFingerprint {
                sig_hash,
                body_hash: sig_hash,
            },
        );
    }

    for ta in hir.type_aliases.values() {
        record_generics(&mut generics, format!("type:{}", ta.name), &ta.generics);
        let sig_hash = hash_type_alias(hir, ta);
        defs.insert(
            format!("type:{}", ta.name),
            DefFingerprint {
                sig_hash,
                body_hash: sig_hash,
            },
        );
    }

    for c in hir.consts.values() {
        let (sig_hash, body_hash) = hash_const(hir, c);
        defs.insert(
            format!("const:{}", c.name),
            DefFingerprint { sig_hash, body_hash },
        );
    }

    // Test selection groups equal display names. Fold every member into the
    // group's fingerprint so the last test cannot mask a prior fixture edit.
    for t in &hir.tests {
        let key = format!("test:{}", t.name);
        let effect = effect_hash(&t.needs, false);
        effects.entry(key.clone())
            .and_modify(|prev| *prev = combine_test_hashes(*prev, effect))
            .or_insert(effect);
        let (sig_hash, body_hash) = hash_test(hir, t);
        defs.entry(key)
            .and_modify(|prev| {
                prev.sig_hash = combine_test_hashes(prev.sig_hash, sig_hash);
                prev.body_hash = combine_test_hashes(prev.body_hash, body_hash);
            })
            .or_insert(DefFingerprint { sig_hash, body_hash });
    }

    let mut def_acc_sum = 0u64;
    let mut def_acc_xor = 0u64;
    for (k, fp) in &defs {
        let (a, b) = def_entry_mix(k, *fp);
        def_acc_sum = def_acc_sum.wrapping_add(a);
        def_acc_xor ^= b;
    }
    let combined_hash = combine_hash(config, defs.len(), def_acc_sum, def_acc_xor);

    FileFingerprints {
        defs,
        generics,
        effects,
        projections,
        config,
        combined_hash,
        def_acc_sum,
        def_acc_xor,
    }
}

/// Borrowed canonical definition key avoiding heap allocation in planning and remapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DefKey<'a> {
    Simple(&'static str, &'a str),
    Qualified(&'static str, &'a str, &'a str),
}

impl DefKey<'_> {
    fn write_to_hasher(self, h: &mut Hasher) {
        match self {
            DefKey::Simple(prefix, name) => {
                h.write_u64((prefix.len() + name.len()) as u64);
                h.write_bytes(prefix.as_bytes());
                h.write_bytes(name.as_bytes());
            }
            DefKey::Qualified(prefix, owner, name) => {
                h.write_u64((prefix.len() + owner.len() + 1 + name.len()) as u64);
                h.write_bytes(prefix.as_bytes());
                h.write_bytes(owner.as_bytes());
                h.write_bytes(b".");
                h.write_bytes(name.as_bytes());
            }
        }
    }
}

pub(crate) fn fn_def_key<'a>(hir: &'a HirModule, f: &'a HirFn) -> DefKey<'a> {
    if let Some(owner) = f.owner {
        let owner_name = hir.def(owner).map(|d| d.name.as_str()).unwrap_or("?");
        DefKey::Qualified("fn:", owner_name, &f.name)
    } else if let Some(tid) = f.trait_id {
        let tname = hir.def(tid).map(|d| d.name.as_str()).unwrap_or("?");
        DefKey::Qualified("fn:", tname, &f.name)
    } else {
        DefKey::Simple("fn:", &f.name)
    }
}

pub(crate) fn def_key_ref<'a>(hir: &'a HirModule, id: DefId) -> Option<DefKey<'a>> {
    if let Some(f) = hir.fns.get(&id) {
        return Some(fn_def_key(hir, f));
    }
    let info = hir.def(id)?;
    Some(match info.kind {
        slime_hir::DefKind::Struct => DefKey::Simple("struct:", &info.name),
        slime_hir::DefKind::Enum => DefKey::Simple("enum:", &info.name),
        slime_hir::DefKind::Trait => DefKey::Simple("trait:", &info.name),
        slime_hir::DefKind::Variant => {
            let parent = hir.enums.values().find(|enumeration| {
                enumeration.variants.iter().any(|variant| variant.def_id == id)
            })?;
            DefKey::Qualified("variant:", &parent.name, &info.name)
        }
        slime_hir::DefKind::TypeAlias => DefKey::Simple("type:", &info.name),
        slime_hir::DefKind::Const => DefKey::Simple("const:", &info.name),
        slime_hir::DefKind::Test => DefKey::Simple("test:", &info.name),
        slime_hir::DefKind::Capability => DefKey::Simple("capability:", &info.name),
        slime_hir::DefKind::Mod => DefKey::Simple("module:", &info.name),
        slime_hir::DefKind::ExternFn => DefKey::Simple("extern_fn:", &info.name),
        slime_hir::DefKind::Impl => DefKey::Simple("impl:", &info.name),
        slime_hir::DefKind::Fn => DefKey::Simple("fn:", &info.name),
    })
}

/// Stable human-readable key for a function or method across edits.
pub(crate) fn fn_key(hir: &HirModule, f: &HirFn) -> String {
    match fn_def_key(hir, f) {
        DefKey::Simple(prefix, name) => format!("{prefix}{name}"),
        DefKey::Qualified(prefix, owner, name) => format!("{prefix}{owner}.{name}"),
    }
}

/// Stable key for any [`DefId`] present in `hir`.
pub(crate) fn def_key(hir: &HirModule, id: DefId) -> Option<String> {
    Some(match def_key_ref(hir, id)? {
        DefKey::Simple(prefix, name) => format!("{prefix}{name}"),
        DefKey::Qualified(prefix, owner, name) => format!("{prefix}{owner}.{name}"),
    })
}

/// Map declaration-order IDs through unique semantic keys. An ambiguous key
/// cannot prove identity and prevents checked-type or navigation reuse.
pub(crate) fn unique_def_remap(old: &HirModule, new: &HirModule) -> Option<HashMap<DefId, DefId>> {
    let mut new_defs = HashMap::with_capacity(new.defs.len());
    for info in &new.defs {
        let key = def_key_ref(new, info.id)?;
        if new_defs.insert(key, info.id).is_some() {
            return None;
        }
    }
    let mut old_keys = HashSet::with_capacity(old.defs.len());
    let mut remap = HashMap::with_capacity(old.defs.len().min(new.defs.len()));
    for info in &old.defs {
        let key = def_key_ref(old, info.id)?;
        if !old_keys.insert(key) {
            return None;
        }
        if let Some(&id) = new_defs.get(&key) {
            remap.insert(info.id, id);
        }
    }
    Some(remap)
}

fn hash_fn_sig(hir: &HirModule, f: &HirFn) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("fn_sig");
    h.write_str(&f.name);
    hash_vis(&mut h, f.vis);
    hash_attrs(&mut h, &f.attrs);
    hash_generics(&mut h, &f.generics);
    h.write_u64(f.params.len() as u64);
    for p in &f.params {
        hash_param(&mut h, hir, p);
    }
    match &f.ret {
        Some(rt) => {
            h.write_bool(true);
            hash_type(&mut h, hir, rt);
        }
        None => h.write_bool(false),
    }
    h.write_u64(f.needs.len() as u64);
    for cap in &f.needs {
        h.write_str(cap);
    }
    let loans = slime_check::infer_fn_return_loans(hir, f);
    h.write_u64(loans.shared_mask);
    h.write_u64(loans.mut_mask);
    h.finish()
}

fn hash_param(h: &mut Hasher, hir: &HirModule, p: &HirParam) {
    h.write_str(&p.name);
    hash_attrs(h, &p.attrs);
    hash_param_mode(h, p.mode);
    h.write_bool(p.is_self);
    match &p.ty {
        Some(t) => {
            h.write_bool(true);
            hash_type(h, hir, t);
        }
        None => h.write_bool(false),
    }
    match &p.refinement {
        Some(r) => {
            h.write_bool(true);
            hash_expr(h, hir, r);
        }
        None => h.write_bool(false),
    }
    match &p.default {
        Some(d) => {
            h.write_bool(true);
            hash_expr(h, hir, d);
        }
        None => h.write_bool(false),
    }
}

fn effect_hash(needs: &[String], no_alloc: bool) -> DefHash {
    let mut h = Hasher::new();
    h.write_bool(no_alloc);
    for cap in needs {
        h.write_str(cap);
    }
    h.finish()
}

fn hash_fields(h: &mut Hasher, hir: &HirModule, fields: &[HirField]) {
    h.write_u64(fields.len() as u64);
    for f in fields {
        h.write_str(&f.name);
        hash_vis(h, f.vis);
        hash_attrs(h, &f.attrs);
        hash_type(h, hir, &f.ty);
        for expr in [&f.refinement, &f.default] {
            h.write_bool(expr.is_some());
            if let Some(expr) = expr {
                hash_expr(h, hir, expr);
            }
        }
    }
}

fn hash_variant(h: &mut Hasher, hir: &HirModule, v: &HirVariant) {
    h.write_str(&v.name);
    hash_attrs(h, &v.attrs);
    match &v.kind {
        HirVariantKind::Unit => h.write_u64(0),
        HirVariantKind::Tuple(tys) => {
            h.write_u64(1);
            h.write_u64(tys.len() as u64);
            for t in tys {
                hash_type(h, hir, t);
            }
        }
        HirVariantKind::Struct(fields) => {
            h.write_u64(2);
            hash_fields(h, hir, fields);
        }
    }
}

fn hash_struct_meta(hir: &HirModule, s: &HirStruct) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("struct_meta");
    h.write_str(&s.name);
    if let Some(info) = hir.def(s.def_id) {
        hash_vis(&mut h, info.vis);
    }
    hash_attrs(&mut h, &s.attrs);
    hash_generics(&mut h, &s.generics);
    h.finish()
}

fn hash_struct_shape(hir: &HirModule, s: &HirStruct) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("struct_shape");
    h.write_str(&s.name);
    if let Some(info) = hir.def(s.def_id) {
        hash_vis(&mut h, info.vis);
    }
    hash_attrs(&mut h, &s.attrs);
    hash_generics(&mut h, &s.generics);
    h.write_u64(s.fields.len() as u64);
    for f in &s.fields {
        h.write_str(&f.name);
        hash_vis(&mut h, f.vis);
        hash_attrs(&mut h, &f.attrs);
        hash_type(&mut h, hir, &f.ty);
        h.write_bool(f.default.is_some());
    }
    h.finish()
}

fn hash_field_projection(hir: &HirModule, s_name: &str, f: &HirField) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("field");
    h.write_str(s_name);
    h.write_str(&f.name);
    hash_vis(&mut h, f.vis);
    hash_attrs(&mut h, &f.attrs);
    hash_type(&mut h, hir, &f.ty);
    for expr in [&f.refinement, &f.default] {
        h.write_bool(expr.is_some());
        if let Some(expr) = expr {
            hash_expr(&mut h, hir, expr);
        }
    }
    h.finish()
}

fn record_struct_projections(
    projections: &mut BTreeMap<String, DefHash>,
    hir: &HirModule,
    s: &HirStruct,
) {
    projections.insert(format!("struct_meta:{}", s.name), hash_struct_meta(hir, s));
    projections.insert(format!("struct_shape:{}", s.name), hash_struct_shape(hir, s));
    for f in &s.fields {
        projections.insert(
            format!("field:{}.{}", s.name, f.name),
            hash_field_projection(hir, &s.name, f),
        );
    }
}

fn hash_enum_meta(hir: &HirModule, e: &HirEnum) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("enum_meta");
    h.write_str(&e.name);
    if let Some(info) = hir.def(e.def_id) {
        hash_vis(&mut h, info.vis);
    }
    hash_attrs(&mut h, &e.attrs);
    hash_generics(&mut h, &e.generics);
    h.finish()
}

fn hash_enum_variant_set(hir: &HirModule, e: &HirEnum) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("enum_variants");
    h.write_str(&e.name);
    if let Some(info) = hir.def(e.def_id) {
        hash_vis(&mut h, info.vis);
    }
    hash_attrs(&mut h, &e.attrs);
    hash_generics(&mut h, &e.generics);
    h.write_u64(e.variants.len() as u64);
    for v in &e.variants {
        h.write_str(&v.name);
    }
    h.finish()
}

fn hash_variant_projection(hir: &HirModule, e_name: &str, v: &HirVariant) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("variant");
    h.write_str(e_name);
    hash_variant(&mut h, hir, v);
    h.finish()
}

fn record_enum_projections(
    projections: &mut BTreeMap<String, DefHash>,
    hir: &HirModule,
    e: &HirEnum,
) {
    projections.insert(format!("enum_meta:{}", e.name), hash_enum_meta(hir, e));
    projections.insert(
        format!("enum_variants:{}", e.name),
        hash_enum_variant_set(hir, e),
    );
    for v in &e.variants {
        projections.insert(
            format!("variant:{}.{}", e.name, v.name),
            hash_variant_projection(hir, &e.name, v),
        );
    }
}

/// Fine-grained public package interface projections computed directly from HIR
/// (no JSON serialization) so cross-package edits invalidate only dependents
/// referencing changed symbols, struct fields, or enum variants.
pub(crate) struct PackageProjections {
    /// Projection key (`fn:...`, `struct_meta:...`, `struct_shape:...`, `field:S.f`,
    /// `enum_meta:...`, `enum_variants:...`, `variant:E.V`, `const:...`, `type:...`,
    /// `trait:...`, `vis:<item>`, `exports:glob`) -> semantic hash.
    pub projections: BTreeMap<String, DefHash>,
    /// Public item key -> named types exposed in its public signature (for sound
    /// transitive invalidation when a re-exported dependency struct/enum changes).
    pub exposed_types: BTreeMap<String, BTreeSet<String>>,
    /// Combined interface hash derived from `projections`.
    pub iface_hash: DefHash,
}

fn collect_named_types(ty: &HirType, out: &mut BTreeSet<String>) {
    match &ty.kind {
        HirTypeKind::Named { name, args, .. } => {
            out.insert(name.clone());
            for a in args {
                collect_named_types(a, out);
            }
        }
        HirTypeKind::Tuple(elems) => {
            for e in elems {
                collect_named_types(e, out);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => {
            collect_named_types(elem, out);
        }
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, p) in params {
                collect_named_types(p, out);
            }
            collect_named_types(ret, out);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

pub(crate) fn compute_package_projections(
    hir: &HirModule,
    public_items: &BTreeSet<String>,
    target: TargetKind,
) -> PackageProjections {
    let mut projections = BTreeMap::new();
    let mut exposed_types: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    let mut glob_h = Hasher::new();
    glob_h.write_str("exports:glob");
    glob_h.write_str(target.as_str());
    glob_h.write_u64(public_items.len() as u64);
    for item in public_items {
        glob_h.write_str(item);
        let mut vh = Hasher::new();
        vh.write_str("vis");
        vh.write_str(target.as_str());
        vh.write_str(item);
        vh.write_bool(true);
        projections.insert(format!("vis:{item}"), vh.finish());
    }
    projections.insert("exports:glob".to_owned(), glob_h.finish());

    for f in hir.fns.values() {
        let owner = f.owner.or(f.trait_id).and_then(|id| hir.def(id));
        let item = owner.map_or(f.name.as_str(), |def| def.name.as_str());
        if !public_items.contains(item) || (!f.vis.is_pub() && f.trait_id.is_none()) {
            continue;
        }
        let key = fn_key(hir, f);
        let mut sh = Hasher::new();
        sh.write_str(target.as_str());
        sh.write_u64(hash_fn_sig(hir, f).0);
        projections.insert(key.clone(), sh.finish());
        let tys = exposed_types.entry(key).or_default();
        for p in &f.params {
            if let Some(t) = &p.ty {
                collect_named_types(t, tys);
            }
        }
        if let Some(rt) = &f.ret {
            collect_named_types(rt, tys);
        }
    }

    for s in hir.structs.values() {
        if !public_items.contains(&s.name) {
            continue;
        }
        let mut mh = Hasher::new();
        mh.write_str(target.as_str());
        mh.write_u64(hash_struct_meta(hir, s).0);
        projections.insert(format!("struct_meta:{}", s.name), mh.finish());
        let mut sh = Hasher::new();
        sh.write_str(target.as_str());
        sh.write_u64(hash_struct_shape(hir, s).0);
        projections.insert(format!("struct_shape:{}", s.name), sh.finish());
        let tys = exposed_types
            .entry(format!("struct_meta:{}", s.name))
            .or_default();
        for f in &s.fields {
            if f.vis.is_pub() {
                let mut fh = Hasher::new();
                fh.write_str(target.as_str());
                fh.write_u64(hash_field_projection(hir, &s.name, f).0);
                projections.insert(format!("field:{}.{}", s.name, f.name), fh.finish());
                collect_named_types(&f.ty, tys);
            }
        }
    }

    for e in hir.enums.values() {
        if !public_items.contains(&e.name) {
            continue;
        }
        let mut mh = Hasher::new();
        mh.write_str(target.as_str());
        mh.write_u64(hash_enum_meta(hir, e).0);
        projections.insert(format!("enum_meta:{}", e.name), mh.finish());
        let mut vh = Hasher::new();
        vh.write_str(target.as_str());
        vh.write_u64(hash_enum_variant_set(hir, e).0);
        projections.insert(format!("enum_variants:{}", e.name), vh.finish());
        let tys = exposed_types
            .entry(format!("enum_meta:{}", e.name))
            .or_default();
        for v in &e.variants {
            let mut ph = Hasher::new();
            ph.write_str(target.as_str());
            ph.write_u64(hash_variant_projection(hir, &e.name, v).0);
            projections.insert(format!("variant:{}.{}", e.name, v.name), ph.finish());
            match &v.kind {
                HirVariantKind::Unit => {}
                HirVariantKind::Tuple(ts) => {
                    for t in ts {
                        collect_named_types(t, tys);
                    }
                }
                HirVariantKind::Struct(fs) => {
                    for f in fs {
                        collect_named_types(&f.ty, tys);
                    }
                }
            }
        }
    }

    for t in hir.traits.values() {
        if !public_items.contains(&t.name) {
            continue;
        }
        let mut h = Hasher::new();
        h.write_str("trait");
        h.write_str(target.as_str());
        h.write_str(&t.name);
        if let Some(info) = hir.def(t.def_id) {
            hash_vis(&mut h, info.vis);
        }
        hash_generics(&mut h, &t.generics);
        h.write_u64(t.methods.len() as u64);
        for mid in &t.methods {
            if let Some(m) = hir.fns.get(mid) {
                h.write_u64(hash_fn_sig(hir, m).0);
            }
        }
        projections.insert(format!("trait:{}", t.name), h.finish());
    }

    for ta in hir.type_aliases.values() {
        if !public_items.contains(&ta.name) {
            continue;
        }
        let mut h = Hasher::new();
        h.write_str(target.as_str());
        h.write_u64(hash_type_alias(hir, ta).0);
        let key = format!("type:{}", ta.name);
        projections.insert(key.clone(), h.finish());
        if let Some(t) = &ta.target {
            collect_named_types(t, exposed_types.entry(key).or_default());
        }
    }

    for c in hir.consts.values() {
        if !public_items.contains(&c.name) {
            continue;
        }
        let (sh, bh) = hash_const(hir, c);
        let mut h = Hasher::new();
        h.write_str(target.as_str());
        h.write_u64(sh.0);
        h.write_u64(bh.0);
        let key = format!("const:{}", c.name);
        projections.insert(key.clone(), h.finish());
        collect_named_types(&c.ty, exposed_types.entry(key).or_default());
    }

    let mut ih = Hasher::new();
    ih.write_u64(projections.len() as u64);
    for (k, v) in &projections {
        ih.write_str(k);
        ih.write_u64(v.0);
    }
    let iface_hash = ih.finish();
    PackageProjections {
        projections,
        exposed_types,
        iface_hash,
    }
}

fn hash_type_alias(hir: &HirModule, ta: &HirTypeAlias) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("type_alias");
    h.write_str(&ta.name);
    if let Some(info) = hir.def(ta.def_id) { hash_vis(&mut h, info.vis); }
    hash_generics(&mut h, &ta.generics);
    if let Some(t) = &ta.target {
        h.write_bool(true);
        hash_type(&mut h, hir, t);
    } else {
        h.write_bool(false);
    }
    h.finish()
}

fn hash_const(hir: &HirModule, c: &HirConst) -> (DefHash, DefHash) {
    let mut sh = Hasher::new();
    sh.write_str("const_sig");
    sh.write_str(&c.name);
    if let Some(info) = hir.def(c.def_id) { hash_vis(&mut sh, info.vis); }
    hash_type(&mut sh, hir, &c.ty);
    let mut bh = Hasher::new();
    bh.write_str("const_body");
    if let Some(v) = &c.value {
        bh.write_bool(true);
        hash_expr(&mut bh, hir, v);
    } else {
        bh.write_bool(false);
    }
    (sh.finish(), bh.finish())
}

fn combine_test_hashes(previous: DefHash, next: DefHash) -> DefHash {
    let mut h = Hasher::new();
    h.write_str("test_group");
    h.write_u64(previous.0);
    h.write_u64(next.0);
    h.finish()
}

fn hash_test(hir: &HirModule, t: &HirTest) -> (DefHash, DefHash) {
    let mut sh = Hasher::new();
    sh.write_str("test_sig");
    sh.write_str(&t.name);
    sh.write_u64(t.params.len() as u64);
    for p in &t.params {
        sh.write_str(&p.name);
        hash_type(&mut sh, hir, &p.ty);
    }
    sh.write_u64(t.needs.len() as u64);
    for c in &t.needs {
        sh.write_str(c);
    }
    let mut bh = Hasher::new();
    bh.write_str("test_body");
    if let Some(fixture) = &t.replay {
        bh.write_str("replay");
        bh.write_str(fixture);
    }
    if let Some(fixture) = &t.releases {
        bh.write_str("releases");
        bh.write_str(fixture);
    }
    hash_block(&mut bh, hir, &t.body);
    (sh.finish(), bh.finish())
}

fn hash_attrs(h: &mut Hasher, attrs: &ValidatedAttrs) {
    h.write_bool(attrs.is_copy);
    h.write_bool(attrs.max_steps.is_some());
    if let Some(steps) = attrs.max_steps {
        h.write_u64(steps);
    }
    h.write_bool(attrs.is_linear);
    h.write_bool(attrs.is_world);
    h.write_bool(attrs.is_step);
    h.write_bool(attrs.is_render);
    h.write_bool(attrs.is_params);
    h.write_bool(attrs.is_no_alloc);
    h.write_bool(attrs.is_fast_math);
    h.write_bool(attrs.is_on_cancel);
    h.write_bool(attrs.is_trusted);
    h.write_bool(attrs.is_uniform);
    h.write_bool(attrs.is_cpu_gpu);
    h.write_bool(attrs.is_flat_interpolate);
    h.write_u64(match attrs.gpu_stage {
        None => 0,
        Some(slime_hir::GpuStage::Vertex) => 1,
        Some(slime_hir::GpuStage::Fragment) => 2,
        Some(slime_hir::GpuStage::Compute) => 3,
    });
    h.write_bool(attrs.within_ulps.is_some());
    if let Some(ulps) = attrs.within_ulps {
        h.write_u64(u64::from(ulps));
    }
    match &attrs.export {
        None => h.write_u64(0),
        Some(None) => h.write_u64(1),
        Some(Some(sym)) => {
            h.write_u64(2);
            h.write_str(sym);
        }
    }
    h.write_bool(attrs.binding.is_some());
    if let Some((group, slot)) = attrs.binding {
        h.write_u64(u64::from(group));
        h.write_u64(u64::from(slot));
    }
    match attrs.location {
        None => h.write_bool(false),
        Some(l) => {
            h.write_bool(true);
            h.write_u64(l as u64);
        }
    }
    match &attrs.builtin {
        None => h.write_bool(false),
        Some(b) => {
            h.write_bool(true);
            h.write_str(b);
        }
    }
    h.write_u64(match attrs.storage {
        None => 0,
        Some(slime_hir::StorageAccess::Read) => 1,
        Some(slime_hir::StorageAccess::ReadWrite) => 2,
    });
    match attrs.workgroup_size {
        None => h.write_bool(false),
        Some([x, y, z]) => {
            h.write_bool(true);
            h.write_u64(x as u64);
            h.write_u64(y as u64);
            h.write_u64(z as u64);
        }
    }
    h.write_u64(attrs.budgets.len() as u64);
    for b in &attrs.budgets {
        h.write_str(&b.metric);
        h.write_u64(b.op as u64);
        h.write_u64(b.limit.to_bits());
    }
    h.write_u64(attrs.derives.len() as u64);
    for d in &attrs.derives {
        h.write_str(d);
    }
}

fn hash_hir_type_structural(h: &mut Hasher, ty: &HirType) {
    match &ty.kind {
        HirTypeKind::Named { name, args, .. } => {
            h.write_u64(1);
            h.write_str(name);
            h.write_u64(args.len() as u64);
            for a in args {
                hash_hir_type_structural(h, a);
            }
        }
        HirTypeKind::Tuple(elems) => {
            h.write_u64(2);
            h.write_u64(elems.len() as u64);
            for e in elems {
                hash_hir_type_structural(h, e);
            }
        }
        HirTypeKind::Array { elem, len } => {
            h.write_u64(3);
            hash_hir_type_structural(h, elem);
            h.write_u64(len.unwrap_or(0) as u64);
        }
        HirTypeKind::Slice(elem) => {
            h.write_u64(4);
            hash_hir_type_structural(h, elem);
        }
        HirTypeKind::Fn { params, ret, needs } => {
            h.write_u64(5);
            h.write_u64(params.len() as u64);
            for (mode, pty) in params {
                hash_param_mode(h, *mode);
                hash_hir_type_structural(h, pty);
            }
            hash_hir_type_structural(h, ret);
            h.write_u64(needs.len() as u64);
            for cap in needs {
                h.write_str(cap);
            }
        }
        HirTypeKind::Infer => h.write_u64(6),
        HirTypeKind::Error => h.write_u64(7),
    }
}

fn hash_generics(h: &mut Hasher, generics: &[HirGenericParam]) {
    h.write_u64(generics.len() as u64);
    for g in generics {
        h.write_str(&g.name);
        h.write_u64(g.bounds.len() as u64);
        for b in &g.bounds {
            h.write_str(b);
        }
        h.write_u64(g.fn_bounds.len() as u64);
        for (name, sig) in &g.fn_bounds {
            h.write_str(name);
            hash_hir_type_structural(h, sig);
        }
    }
}

fn hash_vis(h: &mut Hasher, vis: Visibility) {
    h.write_bool(matches!(vis, Visibility::Public(_)));
}

fn hash_param_mode(h: &mut Hasher, mode: ParamMode) {
    h.write_u64(match mode {
        ParamMode::Read => 0,
        ParamMode::Mut => 1,
        ParamMode::Take => 2,
    });
}

fn hash_arg_mode(h: &mut Hasher, mode: ArgMode) {
    h.write_u64(match mode {
        ArgMode::Normal => 0,
        ArgMode::Mut => 1,
        ArgMode::Take => 2,
    });
}

fn hash_type(h: &mut Hasher, hir: &HirModule, ty: &HirType) {
    hash_attrs(h, &ty.attrs);
    match &ty.kind {
        HirTypeKind::Named { res, name, args } => {
            h.write_u64(1);
            hash_res(h, hir, res);
            h.write_str(name);
            h.write_u64(args.len() as u64);
            for a in args {
                hash_type(h, hir, a);
            }
        }
        HirTypeKind::Tuple(elems) => {
            h.write_u64(2);
            h.write_u64(elems.len() as u64);
            for e in elems {
                hash_type(h, hir, e);
            }
        }
        HirTypeKind::Array { elem, len } => {
            h.write_u64(3);
            hash_type(h, hir, elem);
            h.write_u64(len.unwrap_or(usize::MAX) as u64);
            if let Some(cexpr) = hir.array_const_exprs.get(&ty.id) {
                h.write_bool(true);
                h.write_str(&cexpr.display());
            } else {
                h.write_bool(false);
            }
        }
        HirTypeKind::Slice(elem) => {
            h.write_u64(4);
            hash_type(h, hir, elem);
        }
        HirTypeKind::Fn { params, ret, needs } => {
            h.write_u64(5);
            h.write_u64(params.len() as u64);
            for (m, t) in params {
                hash_param_mode(h, *m);
                hash_type(h, hir, t);
            }
            hash_type(h, hir, ret);
            h.write_u64(needs.len() as u64);
            for n in needs {
                h.write_str(n);
            }
        }
        HirTypeKind::Infer => h.write_u64(6),
        HirTypeKind::Error => h.write_u64(7),
    }
}

fn hash_res(h: &mut Hasher, hir: &HirModule, res: &Resolution) {
    match res {
        Resolution::Def(id) => {
            h.write_u64(1);
            if let Some(key) = def_key_ref(hir, *id) {
                key.write_to_hasher(h);
            }
        }
        Resolution::Local(id) => {
            h.write_u64(2);
            if let Some(l) = hir.local(*id) {
                h.write_str(&l.name);
            }
        }
        Resolution::TypeParam(idx, name) => {
            h.write_u64(3);
            h.write_u64(*idx as u64);
            h.write_str(name);
        }
        Resolution::Builtin(b) => {
            h.write_u64(4);
            hash_builtin(h, *b);
        }
        Resolution::SelfType(def) => {
            h.write_u64(5);
            if let Some(id) = def {
                if let Some(key) = def_key_ref(hir, *id) {
                    key.write_to_hasher(h);
                }
            }
        }
        Resolution::Variant(def, idx) => {
            h.write_u64(6);
            if let Some(key) = def_key_ref(hir, *def) {
                key.write_to_hasher(h);
            }
            h.write_u64(*idx as u64);
        }
        Resolution::Error => h.write_u64(7),
    }
}

fn hash_builtin(h: &mut Hasher, b: BuiltinSym) {
    std::hash::Hash::hash(&b, h);
}

fn hash_block(h: &mut Hasher, hir: &HirModule, b: &HirBlock) {
    h.write_u64(b.stmts.len() as u64);
    for s in &b.stmts {
        hash_stmt(h, hir, s);
    }
    match &b.tail {
        Some(t) => {
            h.write_bool(true);
            hash_expr(h, hir, t);
        }
        None => h.write_bool(false),
    }
}

fn hash_stmt(h: &mut Hasher, hir: &HirModule, s: &HirStmt) {
    match &s.kind {
        HirStmtKind::Let {
            is_mut,
            pattern,
            ty,
            from_sources,
            init,
            else_branch,
        } => {
            h.write_u64(1);
            h.write_bool(*is_mut);
            hash_pattern(h, hir, pattern);
            if let Some(t) = ty {
                h.write_bool(true);
                hash_type(h, hir, t);
            } else {
                h.write_bool(false);
            }
            h.write_u64(from_sources.len() as u64);
            for src in from_sources {
                h.write_str(src);
            }
            hash_expr(h, hir, init);
            h.write_bool(else_branch.is_some());
            if let Some(fallback) = else_branch {
                hash_block(h, hir, fallback);
            }
        }
        HirStmtKind::Assign { target, op, value } => {
            h.write_u64(2);
            hash_assign_op(h, *op);
            hash_expr(h, hir, target);
            hash_expr(h, hir, value);
        }
        HirStmtKind::Expr { expr, has_semi } => {
            h.write_u64(3);
            h.write_bool(*has_semi);
            hash_expr(h, hir, expr);
        }
        HirStmtKind::Defer { body } => {
            h.write_u64(6);
            hash_expr(h, hir, body);
        }
        HirStmtKind::ErrDefer { body } => {
            h.write_u64(7);
            hash_expr(h, hir, body);
        }
        HirStmtKind::WorkgroupVar { name, ty, .. } => {
            h.write_u64(5);
            h.write_str(name);
            hash_type(h, hir, ty);
        }
        HirStmtKind::Item => h.write_u64(4),
    }
}

fn hash_expr(h: &mut Hasher, hir: &HirModule, e: &HirExpr) {
    match &e.kind {
        HirExprKind::Literal(lit) => {
            h.write_u64(1);
            hash_lit(h, lit);
        }
        HirExprKind::Path { segments, res } => {
            h.write_u64(2);
            hash_res(h, hir, res);
            h.write_u64(segments.len() as u64);
            for s in segments {
                h.write_str(s);
            }
        }
        HirExprKind::EnumShorthand { name, args } => {
            h.write_u64(3);
            h.write_str(name);
            if let Some(a) = args {
                h.write_bool(true);
                hash_call_args(h, hir, a);
            } else {
                h.write_bool(false);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            h.write_u64(if matches!(e.kind, HirExprKind::Tuple(_)) { 4 } else { 30 });
            h.write_u64(es.len() as u64);
            for x in es {
                hash_expr(h, hir, x);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            h.write_u64(5);
            hash_expr(h, hir, value);
            hash_expr(h, hir, count);
        }
        HirExprKind::MapLit(pairs) => {
            h.write_u64(6);
            h.write_u64(pairs.len() as u64);
            for (k, v) in pairs {
                hash_expr(h, hir, k);
                hash_expr(h, hir, v);
            }
        }
        HirExprKind::StructLit {
            res,
            name,
            fields,
            rest,
        } => {
            h.write_u64(7);
            hash_res(h, hir, res);
            h.write_str(name);
            h.write_u64(fields.len() as u64);
            for (fname, fexpr, _) in fields {
                h.write_str(fname);
                hash_expr(h, hir, fexpr);
            }
            if let Some(r) = rest {
                h.write_bool(true);
                hash_expr(h, hir, r);
            } else {
                h.write_bool(false);
            }
        }
        HirExprKind::Unary { op, expr } => {
            h.write_u64(8);
            hash_unary_op(h, *op);
            hash_expr(h, hir, expr);
        }
        HirExprKind::Binary { op, lhs, rhs } => {
            h.write_u64(9);
            hash_binary_op(h, *op);
            hash_expr(h, hir, lhs);
            hash_expr(h, hir, rhs);
        }
        HirExprKind::Range {
            start,
            end,
            inclusive,
        } => {
            h.write_u64(10);
            h.write_bool(*inclusive);
            h.write_bool(start.is_some());
            h.write_bool(end.is_some());
            if let Some(s) = start {
                hash_expr(h, hir, s);
            }
            if let Some(en) = end {
                hash_expr(h, hir, en);
            }
        }
        HirExprKind::Try(inner) => {
            h.write_u64(11);
            hash_expr(h, hir, inner);
        }
        HirExprKind::Field { base, field, .. } => {
            h.write_u64(12);
            hash_expr(h, hir, base);
            h.write_str(field);
        }
        HirExprKind::MethodCall {
            base,
            method,
            type_args,
            args,
            ..
        } => {
            h.write_u64(13);
            hash_expr(h, hir, base);
            h.write_str(method);
            h.write_u64(type_args.len() as u64);
            for t in type_args {
                hash_type(h, hir, t);
            }
            hash_call_args(h, hir, args);
        }
        HirExprKind::TypeApply { expr, type_args } => {
            h.write_u64(14);
            hash_expr(h, hir, expr);
            h.write_u64(type_args.len() as u64);
            for t in type_args {
                hash_type(h, hir, t);
            }
        }
        HirExprKind::Call {
            callee,
            type_args,
            args,
        } => {
            h.write_u64(15);
            hash_expr(h, hir, callee);
            h.write_u64(type_args.len() as u64);
            for t in type_args {
                hash_type(h, hir, t);
            }
            hash_call_args(h, hir, args);
        }
        HirExprKind::Index { base, index } => {
            h.write_u64(16);
            hash_expr(h, hir, base);
            hash_expr(h, hir, index);
        }
        HirExprKind::Block(b) => {
            h.write_u64(17);
            hash_block(h, hir, b);
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            h.write_u64(18);
            hash_expr(h, hir, cond);
            hash_block(h, hir, then_branch);
            if let Some(el) = else_branch {
                h.write_bool(true);
                hash_expr(h, hir, el);
            } else {
                h.write_bool(false);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            h.write_u64(19);
            hash_expr(h, hir, scrutinee);
            h.write_u64(arms.len() as u64);
            for arm in arms {
                hash_arm(h, hir, arm);
            }
        }
        HirExprKind::For {
            label,
            binders,
            iter,
            body,
        } => {
            h.write_u64(20);
            h.write_bool(label.is_some());
            if let Some(l) = label {
                h.write_str(l);
            }
            h.write_u64(binders.len() as u64);
            for (is_mut, pat) in binders {
                h.write_bool(*is_mut);
                hash_pattern(h, hir, pat);
            }
            hash_expr(h, hir, iter);
            hash_block(h, hir, body);
        }
        HirExprKind::While { label, cond, body } => {
            h.write_u64(21);
            h.write_bool(label.is_some());
            if let Some(l) = label {
                h.write_str(l);
            }
            hash_expr(h, hir, cond);
            hash_block(h, hir, body);
        }
        HirExprKind::Loop { label, body: b } => {
            h.write_u64(22);
            h.write_bool(label.is_some());
            if let Some(l) = label {
                h.write_str(l);
            }
            hash_block(h, hir, b);
        }
        HirExprKind::Break { label, value: v } => {
            h.write_u64(23);
            h.write_bool(label.is_some());
            if let Some(l) = label {
                h.write_str(l);
            }
            h.write_bool(v.is_some());
            if let Some(x) = v {
                hash_expr(h, hir, x);
            }
        }
        HirExprKind::Continue { label } => {
            h.write_u64(24);
            h.write_bool(label.is_some());
            if let Some(l) = label {
                h.write_str(l);
            }
        }
        HirExprKind::Yield(v) => {
            h.write_u64(34);
            hash_expr(h, hir, v);
        }
        HirExprKind::Return(v) => {
            h.write_u64(25);
            h.write_bool(v.is_some());
            if let Some(x) = v {
                hash_expr(h, hir, x);
            }
        }
        HirExprKind::Assert { cond, message } => {
            h.write_u64(26);
            hash_expr(h, hir, cond);
            h.write_bool(message.is_some());
            if let Some(m) = message {
                hash_expr(h, hir, m);
            }
        }
        HirExprKind::Closure { params, ret, body } => {
            h.write_u64(27);
            h.write_u64(params.len() as u64);
            for (mode, pat, ty) in params {
                hash_param_mode(h, *mode);
                hash_pattern(h, hir, pat);
                h.write_bool(ty.is_some());
                if let Some(t) = ty {
                    hash_type(h, hir, t);
                }
            }
            h.write_bool(ret.is_some());
            if let Some(r) = ret {
                hash_type(h, hir, r);
            }
            hash_expr(h, hir, body);
        }
        HirExprKind::Provide { providers, body } => {
            h.write_u64(28);
            h.write_u64(providers.len() as u64);
            for p in providers {
                hash_expr(h, hir, p);
            }
            hash_block(h, hir, body);
        }
        HirExprKind::FieldProject {
            base, field_name, ..
        } => {
            h.write_u64(33);
            hash_expr(h, hir, base);
            h.write_str(field_name);
        }
        HirExprKind::FormatString { parts } => {
            h.write_u64(31);
            h.write_u64(parts.len() as u64);
            for part in parts {
                match part {
                    slime_hir::HirFormatPart::Literal(s) => {
                        h.write_u64(0);
                        h.write_str(s);
                    }
                    slime_hir::HirFormatPart::Expr { expr, spec, .. } => {
                        h.write_u64(1);
                        hash_expr(h, hir, expr);
                        h.write_bool(spec.is_some());
                        if let Some(sp) = spec {
                            h.write_str(sp);
                        }
                    }
                }
            }
        }
        HirExprKind::ComptimeFor {
            binder_name,
            target,
            kind,
            body,
            ..
        } => {
            h.write_u64(32);
            h.write_str(binder_name);
            hash_type(h, hir, target);
            h.write_u64(match kind {
                slime_syntax::ast::ReflectKind::Fields => 0,
                slime_syntax::ast::ReflectKind::Variants => 1,
                slime_syntax::ast::ReflectKind::Block => 2,
            });
            hash_block(h, hir, body);
        }
        HirExprKind::When {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            h.write_u64(33);
            h.write_str(&cond.format_cond());
            hash_block(h, hir, then_branch);
            if let Some(other) = else_branch {
                h.write_bool(true);
                hash_expr(h, hir, other);
            } else {
                h.write_bool(false);
            }
        }
        HirExprKind::Error => h.write_u64(29),
    }
}

fn hash_call_args(h: &mut Hasher, hir: &HirModule, args: &[HirCallArg]) {
    h.write_u64(args.len() as u64);
    for a in args {
        if let Some(l) = &a.label {
            h.write_bool(true);
            h.write_str(l);
        } else {
            h.write_bool(false);
        }
        hash_arg_mode(h, a.mode);
        hash_expr(h, hir, &a.value);
    }
}

fn hash_arm(h: &mut Hasher, hir: &HirModule, arm: &HirMatchArm) {
    hash_pattern(h, hir, &arm.pattern);
    if let Some(g) = &arm.guard {
        h.write_bool(true);
        hash_expr(h, hir, g);
    } else {
        h.write_bool(false);
    }
    hash_expr(h, hir, &arm.body);
}

fn hash_pattern(h: &mut Hasher, hir: &HirModule, p: &HirPattern) {
    match &p.kind {
        HirPatternKind::Wildcard => h.write_u64(1),
        HirPatternKind::Binding {
            name,
            is_mut,
            subpattern,
            ..
        } => {
            h.write_u64(2);
            h.write_str(name);
            h.write_bool(*is_mut);
            h.write_bool(subpattern.is_some());
            if let Some(sp) = subpattern {
                hash_pattern(h, hir, sp);
            }
        }
        HirPatternKind::Literal { lit, negated } => {
            h.write_u64(3);
            h.write_bool(*negated);
            hash_lit(h, lit);
        }
        HirPatternKind::Range {
            start,
            end,
            inclusive,
        } => {
            h.write_u64(4);
            h.write_bool(*inclusive);
            h.write_bool(start.is_some());
            h.write_bool(end.is_some());
            if let Some(s) = start {
                hash_pattern(h, hir, s);
            }
            if let Some(e) = end {
                hash_pattern(h, hir, e);
            }
        }
        HirPatternKind::Path(res, segs) => {
            h.write_u64(5);
            hash_res(h, hir, res);
            h.write_u64(segs.len() as u64);
            for s in segs {
                h.write_str(s);
            }
        }
        HirPatternKind::EnumShorthand { name, payload } => {
            h.write_u64(6);
            h.write_str(name);
            match payload {
                HirEnumPatPayload::Unit => h.write_u64(0),
                HirEnumPatPayload::Tuple(ps) => {
                    h.write_u64(1);
                    h.write_u64(ps.len() as u64);
                    for x in ps {
                        hash_pattern(h, hir, x);
                    }
                }
                HirEnumPatPayload::Struct { fields, has_rest } => {
                    h.write_u64(2);
                    h.write_bool(*has_rest);
                    hash_pat_fields(h, hir, fields);
                }
            }
        }
        HirPatternKind::TupleStruct {
            res,
            segments,
            fields,
        } => {
            h.write_u64(7);
            hash_res(h, hir, res);
            h.write_u64(segments.len() as u64);
            for s in segments {
                h.write_str(s);
            }
            h.write_u64(fields.len() as u64);
            for x in fields {
                hash_pattern(h, hir, x);
            }
        }
        HirPatternKind::Struct {
            res,
            segments,
            fields,
            has_rest,
        } => {
            h.write_u64(8);
            hash_res(h, hir, res);
            h.write_u64(segments.len() as u64);
            for s in segments {
                h.write_str(s);
            }
            h.write_bool(*has_rest);
            hash_pat_fields(h, hir, fields);
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            h.write_u64(match &p.kind {
                HirPatternKind::Tuple(_) => 9,
                HirPatternKind::Slice(_) => 11,
                _ => 12,
            });
            h.write_u64(ps.len() as u64);
            for x in ps {
                hash_pattern(h, hir, x);
            }
        }
        HirPatternKind::Error => h.write_u64(10),
    }
}

fn hash_pat_fields(h: &mut Hasher, hir: &HirModule, fields: &[HirStructPatField]) {
    h.write_u64(fields.len() as u64);
    for f in fields {
        h.write_str(&f.name);
        h.write_bool(f.is_mut);
        if let Some(p) = &f.pattern {
            h.write_bool(true);
            hash_pattern(h, hir, p);
        } else {
            h.write_bool(false);
        }
    }
}

fn hash_lit(h: &mut Hasher, lit: &Literal) {
    match lit {
        Literal::Int { base, text, suffix } => {
            h.write_u64(1);
            h.write_u64(*base as u64);
            h.write_str(text);
            h.write_str(suffix.as_deref().unwrap_or(""));
        }
        Literal::Float { text, suffix } => {
            h.write_u64(2);
            h.write_str(text);
            h.write_str(suffix.as_deref().unwrap_or(""));
        }
        Literal::String(s) => {
            h.write_u64(3);
            h.write_str(s);
        }
        Literal::RawString { hashes, value } => {
            h.write_u64(6);
            h.write_u64(*hashes as u64);
            h.write_str(value);
        }
        Literal::Char(c) => {
            h.write_u64(4);
            h.write_u64(*c as u64);
        }
        Literal::Bool(b) => {
            h.write_u64(5);
            h.write_bool(*b);
        }
    }
}

fn hash_unary_op(h: &mut Hasher, op: UnaryOp) {
    h.write_u64(match op {
        UnaryOp::Not => 1,
        UnaryOp::Neg => 2,
        UnaryOp::BitNot => 3,
    });
}

fn hash_binary_op(h: &mut Hasher, op: BinaryOp) {
    h.write_u64(op as u64);
}

fn hash_assign_op(h: &mut Hasher, op: AssignOp) {
    h.write_u64(op as u64);
}

#[cfg(test)]
mod tests {
    use super::compute_def_fingerprints;
    use slime_diagnostics::FileId;
    use slime_hir::{lower_module, ModuleId};

    #[test]
    fn same_name_test_hash_covers_each_provider_and_release_fixture() {
        let source = r#"test "time" uses { Clock } replay "a" releases "v1:1:t1" { assert true }
test "time" uses { Clock } replay "b" releases "v1:1:c1" { assert true }
"#;
        let fingerprint = |text: &str| {
            let parsed = slime_syntax::parse(FileId(0), text);
            let hir = lower_module(ModuleId(0), &parsed.module);
            compute_def_fingerprints(&hir).combined_hash
        };
        for old in ["\"a\"", "\"b\"", "\"v1:1:t1\"", "\"v1:1:c1\""] {
            assert_ne!(fingerprint(source), fingerprint(&source.replace(old, "\"updated\"")));
        }
    }

    #[test]
    fn body_resolution_hash_distinguishes_same_name_across_definition_kinds() {
        let body_hash = |source: &str| {
            let parsed = slime_syntax::parse(FileId(0), source);
            let hir = lower_module(ModuleId(0), &parsed.module);
            compute_def_fingerprints(&hir).defs["fn:use_value"].body_hash
        };
        let constant = body_hash("const VALUE: u32 = 1u32\nfn use_value() -> u32 { VALUE }");
        let function = body_hash("fn VALUE() -> u32 { 1u32 }\nfn use_value() -> u32 { VALUE }");
        assert_ne!(constant, function);
    }
}
