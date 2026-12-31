// Frame, physics, and resource inspector panel for apps/slime_editor.
// Consumes `slime.game_inspector.v1` snapshots emitted by packages/game_sdk.

export function validateInspectorSnapshot(snap) {
  if (!snap || snap.schema !== 'slime.game_inspector.v1') {
    throw new Error('Expected slime.game_inspector.v1 snapshot');
  }
  if (!Array.isArray(snap.entities) || !Number.isFinite(snap.tick)) {
    throw new Error('Malformed game inspector snapshot');
  }
  const reqFields = ['slot', 'gen', 'kind', 'flags', 'x', 'y', 'z', 'hw', 'hh', 'hd'];
  for (const e of snap.entities) {
    if (!e || typeof e !== 'object') {
      throw new Error('Malformed game inspector entity');
    }
    for (const k of reqFields) {
      if (!Number.isFinite(e[k])) throw new Error(`Malformed game inspector entity field: ${k}`);
    }
  }
  if (snap.stagesMs !== undefined) {
    if (!snap.stagesMs || typeof snap.stagesMs !== 'object' || Array.isArray(snap.stagesMs)) {
      throw new Error('Malformed game inspector stagesMs');
    }
    for (const [k, v] of Object.entries(snap.stagesMs)) {
      if (!Number.isFinite(v)) throw new Error(`Malformed game inspector stage: ${k}`);
    }
  }
  const overlaps = [];
  for (let i = 0; i < snap.entities.length; i++) {
    const a = snap.entities[i];
    if (!(a.flags & 1)) continue;
    for (let j = i + 1; j < snap.entities.length; j++) {
      const b = snap.entities[j];
      if (!(b.flags & 1)) continue;
      if (!((a.flags & 4) || (b.flags & 4))) continue;
      const ox = (a.hw + b.hw) - Math.abs(a.x - b.x);
      const oy = (a.hh + b.hh) - Math.abs(a.y - b.y);
      const oz = (a.hd + b.hd) - Math.abs(a.z - b.z);
      if (ox > 0 && oy > 0 && oz > 0) {
        overlaps.push({a: a.slot, b: b.slot, ox, oy, oz});
      }
    }
  }
  const stageTotalMs = Object.values(snap.stagesMs || {}).reduce((acc, v) => acc + Number(v || 0), 0);
  return {
    tick: snap.tick,
    score: snap.score,
    contacts: snap.contacts,
    assetGen: snap.assetGen,
    pluginId: snap.pluginId,
    pluginCaps: snap.pluginCaps,
    checksum: snap.checksum,
    liveEntities: snap.liveEntities,
    entityCap: snap.entityCap,
    bufferBytes: snap.bufferBytes,
    memoryBytes: snap.memoryBytes,
    stageTotalMs: Number(stageTotalMs.toFixed(4)),
    overlaps,
  };
}

function esc(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

export function renderGameInspector(container, snap) {
  const report = validateInspectorSnapshot(snap);
  const rows = snap.entities.slice(0, 16).map(e =>
    `<tr><td>#${esc(e.slot)} g${esc(e.gen)}</td><td>k${esc(e.kind)}</td><td>${esc(e.x)},${esc(e.y)},${esc(e.z)}</td><td>${esc(e.vx)},${esc(e.vy)},${esc(e.vz)}</td><td>m${esc(e.mat)}</td></tr>`
  ).join('');
  const stages = Object.entries(snap.stagesMs || {}).map(([name, ms]) =>
    `<span>${esc(name)}: ${Number(ms).toFixed(3)}ms</span>`
  ).join(' · ');
  container.innerHTML = `
    <div class="gi-summary">
      <strong>Tick ${esc(report.tick)}</strong> · score ${esc(report.score)} · contacts ${esc(report.contacts)} ·
      entities ${esc(report.liveEntities)}/${esc(report.entityCap)} · assetGen ${esc(report.assetGen)} ·
      plugin ${esc(report.pluginId)} (caps=${esc(report.pluginCaps)}) ·
      buf ${esc(report.bufferBytes)} B · mem ${esc(report.memoryBytes)} B ·
      <code>${esc(report.checksum)}</code>
    </div>
    <div class="gi-stages">${stages || 'no stage timings'} (total ${esc(report.stageTotalMs)} ms)</div>
    <div class="gi-overlaps">${report.overlaps.length ? `Overlaps: ${report.overlaps.length}` : '0 solid overlaps'}</div>
    <table class="gi-table"><thead><tr><th>Entity</th><th>Kind</th><th>Pos (mm)</th><th>Vel (mm/t)</th><th>Mat</th></tr></thead><tbody>${rows}</tbody></table>
  `;
  return report;
}

if (typeof document !== 'undefined') {
  const input = document.getElementById('inspector-file');
  const body = document.getElementById('inspector-body');
  if (input && body) {
    input.addEventListener('change', async () => {
      const file = input.files?.[0];
      if (!file) return;
      try {
        renderGameInspector(body, JSON.parse(await file.text()));
      } catch (err) {
        body.textContent = err instanceof Error ? err.message : 'Invalid snapshot JSON';
      }
    });
  }
}
