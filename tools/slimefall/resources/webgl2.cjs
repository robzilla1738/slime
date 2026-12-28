// Verify the WebGL2 draw path with the same lower row as the Metal and Dawn
// readbacks. A distinct upper row catches vertical coordinate changes.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { chromium } = require("playwright");

async function readback() {
  const read = file => readFileSync(join(process.argv[2], file), "utf8");
  const { glsl_es } = JSON.parse(read("typed.manifest.json"));
  const entries = glsl_es.entry_points.map(e => ({ ...e, code: read(e.file) }));
  assert.deepEqual(entries.map(e => [e.source_name, e.stage]), [
    ["cover", "vertex"], ["readback", "fragment"],
  ]);
  const executablePath = process.env.SLIME_TEST_CHROME;
  const browser = await chromium.launch({
    ...(executablePath ? { executablePath } : { channel: "chrome" }),
    chromiumSandbox: true,
    headless: true,
  });
  try {
    const page = await browser.newPage();
    const rgba = await page.evaluate(entries => {
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 2;
      const gl = canvas.getContext("webgl2", { antialias: false, premultipliedAlpha: false });
      if (!gl) throw Error("No WebGL2 context");
      const program = gl.createProgram();
      for (const entry of entries) {
        const shader = gl.createShader(entry.stage === "vertex" ? gl.VERTEX_SHADER : gl.FRAGMENT_SHADER);
        gl.shaderSource(shader, entry.code);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(shader));
        gl.attachShader(program, shader);
      }
      gl.linkProgram(program);
      if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
      gl.useProgram(program);
      const slots = entries.flatMap(e => e.textures);
      if (slots.length !== 2) throw Error("Expected two reflected texture uniforms");
      for (const [unit, t] of slots.entries()) {
        const location = gl.getUniformLocation(program, t.name);
        if (location === null) throw Error("Missing texture uniform " + t.name);
        gl.uniform1i(location, unit);
        gl.activeTexture(gl.TEXTURE0 + unit);
        gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
        const sampler = gl.createSampler();
        gl.bindSampler(unit, sampler);
        gl.samplerParameteri(sampler, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.samplerParameteri(sampler, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
        if (t.group === 0 && t.binding === 7 && t.sampler_group === 1 && t.sampler_binding === 1) {
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.DEPTH_COMPONENT16, 2, 1, 0, gl.DEPTH_COMPONENT,
            gl.UNSIGNED_SHORT, Uint16Array.of(32768, 32768));
          gl.samplerParameteri(sampler, gl.TEXTURE_COMPARE_MODE, gl.COMPARE_REF_TO_TEXTURE);
          gl.samplerParameteri(sampler, gl.TEXTURE_COMPARE_FUNC, gl.LEQUAL);
        } else if (t.group === 1 && t.binding === 5 && t.sampler_group === 0 && t.sampler_binding === 2) {
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE,
            Uint8Array.of(64, 96, 0, 127, 192, 224, 0, 255, 16, 0, 0, 255, 32, 0, 0, 255));
        } else {
          throw Error("Unexpected texture or sampler slots " + JSON.stringify(t));
        }
      }
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      const bytes = new Uint8Array(16);
      gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, bytes);
      const error = gl.getError();
      if (error !== gl.NO_ERROR) throw Error("WebGL error " + error);
      return Array.from(bytes);
    }, entries);
    assert.deepEqual(rgba, [64, 224, 255, 127, 192, 224, 0, 255, 16, 224, 255, 255, 32, 224, 0, 255]);
    console.log("WebGL2 returned", rgba);
  } finally {
    await browser.close();
  }
}

readback().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
