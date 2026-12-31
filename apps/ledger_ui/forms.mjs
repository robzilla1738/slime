import {UiKitCore, FORM_ERR, REPLAY_EVENT} from './core.mjs';
import {mountShell} from './shell.mjs';

const byId = id => document.getElementById(id);
const wasmBytes = await (await fetch('./ui_kit.wasm')).arrayBuffer();
const core = await UiKitCore.create(wasmBytes);
const replay = core.createReplay(3, 256, 0, 0);
let tick = 0;

const MESSAGES = {
  [FORM_ERR.OK]: '',
  [FORM_ERR.REQUIRED]: 'This field is required.',
  [FORM_ERR.TOO_SHORT]: 'Must be at least 6 characters.',
  [FORM_ERR.TOO_LONG]: 'Must be at most 32 characters.',
  [FORM_ERR.NOT_INT]: 'Enter a whole number.',
  [FORM_ERR.BELOW_MIN]: 'Must be 0 or greater.',
  [FORM_ERR.ABOVE_MAX]: 'Must be 9,999 or less.',
  [FORM_ERR.BAD_EMAIL]: 'Enter a valid email address.',
  [FORM_ERR.BAD_SLUG]: 'Use lowercase letters, digits, and single hyphens.',
  [FORM_ERR.BAD_HEX_COLOR]: 'Use #rgb or #rrggbb hex color syntax.',
  [FORM_ERR.MISMATCH]: 'Values must match.',
  [FORM_ERR.BAD_URL]: 'Use https://, http://, or a relative /path.',
};

const fields = [
  ['f-name', 'e-slug', v => core.validateSlug(v, true)],
  ['f-email', 'e-email', v => core.validateEmail(v, true)],
  ['f-qty', 'e-qty', v => core.validateInt(v, 0, 9999, true)],
  ['f-url', 'e-url', v => core.validateUrl(v, true)],
  ['f-color', 'e-color', v => core.validateHexColor(v, true)],
  ['f-pass', 'e-pass', v => core.validateLength(v, 6, 32)],
  ['f-pass2', 'e-pass2', v => core.validateMatch(byId('f-pass').value, v)],
];

function validateAll() {
  let firstInvalid = null;
  let count = 0;
  for (const [id, errId, fn] of fields) {
    const el = byId(id);
    const code = fn(el.value);
    byId(errId).textContent = MESSAGES[code] ?? 'Invalid value.';
    if (code !== FORM_ERR.OK) {
      el.setAttribute('aria-invalid', 'true');
      if (!firstInvalid) firstInvalid = el;
      count++;
    } else {
      el.removeAttribute('aria-invalid');
    }
  }
  const summary = byId('form-summary');
  if (count > 0) {
    summary.hidden = false;
    summary.textContent = `${count} field(s) need attention.`;
  } else {
    summary.hidden = true;
    summary.textContent = '';
  }
  return firstInvalid;
}

byId('intake-form').addEventListener('submit', e => {
  e.preventDefault();
  const bad = validateAll();
  replay.push(tick, REPLAY_EVENT.FORM_SUBMIT, 1, bad ? 0 : 1, 0, 0, 0);
  tick += 8;
  if (bad) {
    byId('f-status').textContent = '';
    bad.focus();
    return;
  }
  byId('f-status').textContent = 'Form validated and accepted.';
});

byId('f-fill').onclick = () => {
  byId('f-name').value = 'field-audit-01';
  byId('f-email').value = 'owner@slime.dev';
  byId('f-qty').value = '٤٢';
  byId('f-url').value = 'https://slime.dev/docs';
  byId('f-color').value = '#07684d';
  byId('f-pass').value = 'slime-ui-kit';
  byId('f-pass2').value = 'slime-ui-kit';
  validateAll();
};

byId('intake-form').addEventListener('reset', () => {
  requestAnimationFrame(() => {
    fields.forEach(([id, errId]) => {
      byId(id).removeAttribute('aria-invalid');
      byId(errId).textContent = '';
    });
    byId('form-summary').hidden = true;
    byId('f-status').textContent = '';
  });
});

mountShell({activeApp: 'forms', replay});
window.__y03 = {core, replay};
document.documentElement.dataset.ready = 'true';
