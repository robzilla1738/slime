// Shared application chrome for all seven Y03 apps:
// navigation strip, theme/high-contrast & locale/RTL pickers, live region,
// accessible SLU1 Replay modal with focus trap & Escape restore, and frame probe.
import {LOCALES, applyLocale} from './i18n.mjs';

const APP_LINKS = [
  ['inventory', 'index.html'],
  ['notes', 'notes.html'],
  ['forms', 'forms.html'],
  ['charts', 'charts.html'],
  ['tasks', 'tasks.html'],
  ['settings', 'settings.html'],
  ['reader', 'reader.html'],
];

export function mountShell({activeApp, replay, onThemeChange, onLocaleChange, onVerifyReplay}) {
  const skip = document.createElement('a');
  skip.className = 'skip-link';
  skip.href = '#main';

  const header = document.createElement('header');
  header.className = 'uk-header';

  const brand = document.createElement('a');
  brand.className = 'uk-brand';
  brand.href = 'index.html';
  brand.innerHTML = '<svg viewBox="0 0 32 32" aria-hidden="true"><path d="M1 9 16 1l15 8-15 8zM1 14l15 8 15-8v5l-15 8-15-8z"/></svg><span>Slime UI Kit</span>';

  const nav = document.createElement('nav');
  nav.className = 'uk-nav';
  nav.setAttribute('aria-label', 'Applications');
  const linkEls = APP_LINKS.map(([key, href]) => {
    const a = document.createElement('a');
    a.href = href;
    a.dataset.app = key;
    if (key === activeApp) a.setAttribute('aria-current', 'page');
    nav.append(a);
    return a;
  });

  const prefs = document.createElement('div');
  prefs.className = 'uk-prefs';

  const langSel = document.createElement('select');
  langSel.id = 'uk-lang';
  langSel.innerHTML = '<option value="en">English</option><option value="ar">العربية</option><option value="ja">日本語</option>';

  const themeSel = document.createElement('select');
  themeSel.id = 'uk-theme';

  const replayBtn = document.createElement('button');
  replayBtn.id = 'uk-replay-btn';
  replayBtn.type = 'button';

  prefs.append(langSel, themeSel, replayBtn);
  header.append(brand, nav, prefs);

  const live = document.createElement('div');
  live.id = 'uk-live';
  live.className = 'sr-only';
  live.setAttribute('aria-live', 'polite');

  // Accessible Replay Modal with focus trap and Escape restoration.
  const backdrop = document.createElement('div');
  backdrop.className = 'uk-backdrop';
  backdrop.hidden = true;
  backdrop.innerHTML = `
    <div class="uk-dialog" role="dialog" aria-modal="true" aria-labelledby="uk-replay-title" id="uk-replay-dialog">
      <div class="uk-stack">
        <div class="uk-row" style="justify-content:space-between">
          <h2 id="uk-replay-title"></h2>
          <button type="button" id="uk-replay-close" class="ghost"></button>
        </div>
        <p id="uk-replay-hint" class="uk-muted"></p>
        <div class="uk-row">
          <span class="uk-badge uk-num" id="uk-replay-count"></span>
          <code class="uk-rt-code uk-num" id="uk-replay-hash"></code>
        </div>
        <div class="uk-row">
          <button type="button" id="uk-replay-verify" class="primary"></button>
          <span id="uk-replay-status" class="uk-status" role="status"></span>
        </div>
        <pre id="uk-replay-log" class="uk-rt-preview uk-num" style="max-height:14rem;overflow:auto;font-size:0.8rem" dir="ltr"></pre>
      </div>
    </div>`;

  document.body.prepend(skip, header);
  document.body.append(live, backdrop);

  const announce = msg => { live.textContent = ''; requestAnimationFrame(() => { live.textContent = msg; }); };
  let lastFocus = null;
  let loc = LOCALES.en;

  function refreshLocale(lang) {
    loc = applyLocale(lang);
    skip.textContent = loc.skip;
    langSel.setAttribute('aria-label', loc.language);
    themeSel.setAttribute('aria-label', loc.theme);
    const curTheme = themeSel.value || document.documentElement.dataset.theme || 'system';
    themeSel.replaceChildren(
      new Option(loc.system, 'system'),
      new Option(loc.light, 'light'),
      new Option(loc.dark, 'dark'),
      new Option(loc.hcLight, 'hc-light'),
      new Option(loc.hcDark, 'hc-dark'),
    );
    themeSel.value = curTheme;
    replayBtn.textContent = loc.replay;
    linkEls.forEach(a => { a.textContent = loc.apps[a.dataset.app]; });
    backdrop.querySelector('#uk-replay-title').textContent = loc.replayTitle;
    backdrop.querySelector('#uk-replay-hint').textContent = loc.replayHint;
    backdrop.querySelector('#uk-replay-verify').textContent = loc.verify;
    backdrop.querySelector('#uk-replay-close').textContent = loc.close;
    onLocaleChange?.(lang, loc);
  }

  function updateReplayView() {
    if (!replay) return;
    backdrop.querySelector('#uk-replay-count').textContent = `${replay.eventCount} ${loc.events}`;
    backdrop.querySelector('#uk-replay-hash').textContent = `${loc.checksum}: ${replay.checksumHex}`;
    const events = replay.events().slice(-24);
    backdrop.querySelector('#uk-replay-log').textContent = events
      .map((e, i) => `${i}: t=${e.tickMs}ms kind=${e.kind} target=${e.targetId} a=${e.a} b=${e.b} c=${e.c}`)
      .join('\n') || '(no events yet)';
  }

  function openReplay() {
    lastFocus = document.activeElement;
    updateReplayView();
    backdrop.hidden = false;
    backdrop.querySelector('#uk-replay-verify').focus();
  }

  function closeReplay() {
    backdrop.hidden = true;
    lastFocus?.focus?.();
  }

  replayBtn.addEventListener('click', openReplay);
  backdrop.querySelector('#uk-replay-close').addEventListener('click', closeReplay);
  backdrop.querySelector('#uk-replay-verify').addEventListener('click', () => {
    const ok = onVerifyReplay ? onVerifyReplay() : (replay ? replay.validate() : true);
    const out = backdrop.querySelector('#uk-replay-status');
    out.textContent = ok ? `${loc.verified} · ${replay?.checksumHex ?? ''}` : loc.mismatch;
    out.style.color = ok ? 'var(--accent)' : 'var(--error)';
    announce(out.textContent);
  });
  backdrop.addEventListener('keydown', e => {
    if (e.key === 'Escape') { e.preventDefault(); closeReplay(); return; }
    if (e.key === 'Tab') {
      const focusable = Array.from(backdrop.querySelectorAll('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'));
      const first = focusable[0], last = focusable[focusable.length - 1];
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    }
  });

  themeSel.addEventListener('change', () => {
    document.documentElement.dataset.theme = themeSel.value;
    onThemeChange?.(themeSel.value);
  });
  langSel.addEventListener('change', () => refreshLocale(langSel.value));

  refreshLocale(new URLSearchParams(location.search).get('lang') || 'en');
  if (new URLSearchParams(location.search).get('lang')) langSel.value = new URLSearchParams(location.search).get('lang');
  const startTheme = new URLSearchParams(location.search).get('theme');
  if (startTheme) {
    document.documentElement.dataset.theme = startTheme;
    themeSel.value = startTheme;
  }

  return {
    announce,
    setTheme(t) { document.documentElement.dataset.theme = t; themeSel.value = t; onThemeChange?.(t); },
    setLocale(l) { langSel.value = l; refreshLocale(l); },
    get locale() { return loc; },
  };
}
