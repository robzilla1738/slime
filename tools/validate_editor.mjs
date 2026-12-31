#!/usr/bin/env node
/**
 * Validates `editors/vscode-slime/`:
 *   1. Parses `package.json`, `language-configuration.json`, and `syntaxes/slime.tmLanguage.json`.
 *   2. Verifies contributed file paths exist and entry JS passes `node --check`.
 *   3. Compiles EVERY regex in `slime.tmLanguage.json` (`match`, `begin`, `end`, `while`,
 *      plus `language-configuration.json` patterns) with `new RegExp(...)`.
 *   4. Extracts the exact reserved keywords from `docs/spec/01-grammar-and-types.md`
 *      and `crates/slime-syntax/src/token.rs`, verifies they match, and verifies
 *      100% coverage (and zero banned keywords like `null`/`unsafe`/`as`) in
 *      `slime.tmLanguage.json`.
 *   5. Spot-checks regex matches for attributes (`@!`, `@gpu`), raw strings (`r#"..."#`),
 *      numeric suffixes (`10u32`, `1.5f32`), `.Variant` shorthand, and nested block comments.
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(__dirname, "..");
const EXT_DIR = join(ROOT, "editors/vscode-slime");
const SPEC_01 = join(ROOT, "docs/spec/01-grammar-and-types.md");
const TOKEN_RS = join(ROOT, "crates/slime-syntax/src/token.rs");

function readJson(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

function collectRegexes(node, path, out) {
  if (!node || typeof node !== "object") return;
  if (Array.isArray(node)) {
    node.forEach((item, idx) => collectRegexes(item, `${path}[${idx}]`, out));
    return;
  }
  for (const [k, v] of Object.entries(node)) {
    if (["match", "begin", "end", "while"].includes(k) && typeof v === "string") {
      out.push({ path: `${path}.${k}`, pattern: v });
    } else {
      collectRegexes(v, `${path}.${k}`, out);
    }
  }
}

function extractSpecKeywords() {
  const md = readFileSync(SPEC_01, "utf8");
  const m = md.match(/<!-- BEGIN GENERATED: spec_keywords -->\s*```text\s*([\s\S]*?)```/i);
  assert.ok(m, "could not find generated spec_keywords block in docs/spec/01-grammar-and-types.md");
  const kws = m[1].trim().split(/\s+/).filter(Boolean);
  assert.ok(kws.length > 0, "spec_keywords block is empty");
  return kws;
}

function extractTokenKeywords() {
  const src = readFileSync(TOKEN_RS, "utf8");
  const fnMatch = src.match(/pub fn keyword\(word: &str\) -> Option<Self> \{([\s\S]*?)\n    \}/);
  assert.ok(fnMatch, "could not find TokenKind::keyword in crates/slime-syntax/src/token.rs");
  const kws = [...fnMatch[1].matchAll(/"([A-Za-z_][A-Za-z0-9_]*)"\s*=>\s*Self::/g)].map((m) => m[1]);
  assert.ok(kws.length > 0, "TokenKind::keyword matched zero keywords");
  return kws;
}

function main() {
  const pkgPath = join(EXT_DIR, "package.json");
  const langCfgPath = join(EXT_DIR, "language-configuration.json");
  const tmPath = join(EXT_DIR, "syntaxes/slime.tmLanguage.json");

  const pkg = readJson(pkgPath);
  const langCfg = readJson(langCfgPath);
  const tm = readJson(tmPath);

  // Verify contributed paths exist.
  assert.ok(existsSync(resolve(EXT_DIR, pkg.main)), `missing main: ${pkg.main}`);
  assert.equal(pkg.contributes.languages[0].id, "slime");
  assert.ok(existsSync(resolve(EXT_DIR, pkg.contributes.languages[0].configuration)));
  assert.ok(existsSync(resolve(EXT_DIR, pkg.contributes.grammars[0].path)));
  assert.equal(tm.scopeName, "source.slime");

  for (const file of [pkg.main, "src/compare.js", "src/review.js", "src/onboarding.js"]) {
    execFileSync(process.execPath, ["--check", resolve(EXT_DIR, file)], { stdio: "inherit" });
  }
  for (const cmd of ["slime.reviewChange", "slime.newProject", "slime.openExample", "slime.explainError"]) {
    assert.ok(pkg.contributes.commands.some(c => c.command === cmd), `missing command ${cmd}`);
  }

  // Compile every regex in language-configuration.json.
  for (const [name, pat] of [
    ["wordPattern", langCfg.wordPattern],
    ["folding.start", langCfg.folding?.markers?.start],
    ["folding.end", langCfg.folding?.markers?.end],
    ["indentation.increase", langCfg.indentationRules?.increaseIndentPattern],
    ["indentation.decrease", langCfg.indentationRules?.decreaseIndentPattern],
  ]) {
    if (pat) new RegExp(pat);
    else throw new Error(`missing language-configuration pattern: ${name}`);
  }

  // Compile every TextMate regex (skipping Oniguruma backreference `\1` for JS RegExp check).
  const regexes = [];
  collectRegexes(tm, "tm", regexes);
  assert.ok(regexes.length >= 20, `expected >= 20 TextMate regexes, got ${regexes.length}`);
  for (const { path, pattern } of regexes) {
    // Strip TextMate/Oniguruma backreference `\1` in raw-string end rule when validating under JS RegExp.
    const jsPattern = pattern.includes("\\1") ? pattern.replace("\\1", "#+") : pattern;
    try {
      new RegExp(jsPattern);
    } catch (err) {
      throw new Error(`Invalid regex at ${path}: ${pattern} (${err.message})`);
    }
  }

  // Verify spec keywords match token.rs and 100% coverage (and zero banned keywords).
  const specKeywords = extractSpecKeywords();
  const tokenKeywords = extractTokenKeywords();
  assert.deepEqual(
    [...specKeywords].sort(),
    [...tokenKeywords].sort(),
    "docs/spec/01-grammar-and-types.md keywords do not match crates/slime-syntax/src/token.rs"
  );
  const kwPatterns = tm.repository.keywords.patterns.map((p) => new RegExp(p.match));
  const v05KwPatterns = tm.repository["v05-keywords"].patterns.map((p) => new RegExp(p.match));
  const allKwPatterns = [...kwPatterns, ...v05KwPatterns];
  for (const kw of specKeywords) {
    assert.ok(
      kwPatterns.some((re) => re.test(kw)),
      `keyword "${kw}" is not matched by slime.tmLanguage.json`
    );
  }
  for (const kw of ["view", "from", "comptime", "dyn", "tasks", "spawn", "par", "stored"]) {
    assert.ok(
      v05KwPatterns.some((re) => re.test(kw)),
      `v0.5 contextual keyword "${kw}" is not matched by slime.tmLanguage.json`
    );
  }
  for (const banned of ["null", "nil", "unsafe", "try", "catch", "throw", "class", "extends", "as", "needs", "provide"]) {
    assert.ok(
      !allKwPatterns.some((re) => re.test(banned)),
      `banned keyword "${banned}" must not match keyword rules`
    );
  }

  // Spot-check key lexical constructs.
  const allMatch = (repoKey, sample) =>
    tm.repository[repoKey].patterns.some((p) => p.match && new RegExp(p.match).test(sample));
  assert.ok(allMatch("attributes", "@!budget"));
  assert.ok(allMatch("attributes", "@gpu"));
  for (const attr of ["@on_cancel", "@cpu_gpu", "@fast_math", "@interpolate"]) {
    assert.ok(allMatch("attributes", attr), `attribute "${attr}" must match`);
  }
  assert.ok(allMatch("numbers", "10u32"));
  assert.ok(allMatch("numbers", "0xDEAD_BEEFu64"));
  assert.ok(allMatch("numbers", "1.5f32"));
  assert.ok(allMatch("types", "vec3u"));
  assert.ok(allMatch("types", "mat4"));
  assert.ok(allMatch("types", "table"));
  assert.ok(allMatch("types", "Tape"));
  for (const ty of ["columns", "gpu_buf", "gpu_columns", "StrSpan", "ByteSpan", "StrSpan64", "Owned", "Shared", "Chan", "Lock", "Secret"]) {
    assert.ok(allMatch("types", ty), `v0.5 type "${ty}" must match`);
  }
  const strPats = tm.repository.strings.patterns[2].patterns;
  const interpRule = strPats.find((p) => p.name === "meta.interpolation.slime");
  assert.ok(interpRule, "missing meta.interpolation.slime rule");
  const interpRe = new RegExp(interpRule.match);
  assert.equal(interpRe.exec('"{x:.1}"')?.[1], "x");
  assert.equal(interpRe.exec('"{x:.1}"')?.[2], ".1");
  assert.equal(interpRe.exec('"{order.total}"')?.[1], "order.total");
  assert.ok(!interpRe.test("{{literal}}"), "escaped braces must not match interpolation");
  assert.ok(new RegExp(tm.repository["enum-shorthand"].match).test(".Space"));
  assert.ok(!new RegExp(tm.repository["enum-shorthand"].match).test("foo.Space"));
  assert.ok(new RegExp(tm.repository.strings.patterns[0].begin).test('r#"hello"#'));
  assert.ok(!new RegExp(tm.repository.strings.patterns[1].begin).test('foo_r"hello"'));
  assert.equal(tm.repository["block-comment"].patterns[0].include, "#block-comment");

  // Verify operator rules match multi-character operators atomically on first match.
  const firstOpScope = (sample) => {
    for (const rule of tm.repository.operators.patterns) {
      const m = new RegExp(`^(?:${rule.match})`).exec(sample);
      if (m && m[0] === sample) return rule.name;
      if (m) return `SPLIT(${m[0]})`;
    }
    return null;
  };
  assert.equal(firstOpScope("=="), "keyword.operator.comparison.slime");
  assert.equal(firstOpScope("=>"), "keyword.operator.arrow.slime");
  assert.equal(firstOpScope("->"), "keyword.operator.arrow.slime");
  assert.equal(firstOpScope("<<"), "keyword.operator.bitwise.slime");
  assert.equal(firstOpScope(">>"), "keyword.operator.bitwise.slime");
  assert.equal(firstOpScope("<<="), "keyword.operator.assignment.slime");
  assert.equal(firstOpScope(">>="), "keyword.operator.assignment.slime");
  assert.equal(firstOpScope("..="), "keyword.operator.range.slime");
  assert.equal(firstOpScope("="), "keyword.operator.assignment.slime");

  console.log(
    `All vscode-slime checks passed (${regexes.length} regexes, ${specKeywords.length}/${tokenKeywords.length} keywords, extension.js syntax OK).`
  );
}

main();
