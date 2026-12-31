// Shared localization strings and digit normalization for all seven Y03 apps.

export const LOCALES = Object.freeze({
  en: {
    dir: 'ltr',
    lang: 'en',
    skip: 'Skip to content',
    theme: 'Theme',
    language: 'Language',
    replay: 'Replay',
    verify: 'Verify',
    close: 'Close',
    system: 'System',
    light: 'Light',
    dark: 'Dark',
    hcLight: 'High contrast (light)',
    hcDark: 'High contrast (dark)',
    apps: {
      inventory: 'Inventory',
      notes: 'Notes',
      forms: 'Forms',
      charts: 'Charts',
      tasks: 'Tasks',
      settings: 'Settings',
      reader: 'Reader',
    },
    replayTitle: 'Session recording & replay',
    replayHint: 'Deterministic SLU1 event journal backed by Slime FNV-1a64 checksums.',
    events: 'events',
    checksum: 'Checksum',
    verified: 'Replay verified',
    mismatch: 'Replay mismatch',
  },
  ar: {
    dir: 'rtl',
    lang: 'ar',
    skip: 'انتقل إلى المحتوى',
    theme: 'المظهر',
    language: 'اللغة',
    replay: 'إعادة التشغيل',
    verify: 'تحقق',
    close: 'إغلاق',
    system: 'النظام',
    light: 'فاتح',
    dark: 'داكن',
    hcLight: 'تباين عالٍ (فاتح)',
    hcDark: 'تباين عالٍ (داكن)',
    apps: {
      inventory: 'المخزون',
      notes: 'الملاحظات',
      forms: 'النماذج',
      charts: 'المخططات',
      tasks: 'المهام',
      settings: 'الإعدادات',
      reader: 'القارئ',
    },
    replayTitle: 'تسجيل الجلسة وإعادة التشغيل',
    replayHint: 'سجل أحداث حتمي SLU1 مدعوم بتحقق FNV-1a64 من Slime.',
    events: 'حدث',
    checksum: 'التحقق',
    verified: 'تم التحقق من إعادة التشغيل',
    mismatch: 'عدم تطابق إعادة التشغيل',
  },
  ja: {
    dir: 'ltr',
    lang: 'ja',
    skip: '本文へ移動',
    theme: 'テーマ',
    language: '言語',
    replay: '再生',
    verify: '検証',
    close: '閉じる',
    system: 'システム',
    light: 'ライト',
    dark: 'ダーク',
    hcLight: 'ハイコントラスト (明)',
    hcDark: 'ハイコントラスト (暗)',
    apps: {
      inventory: '在庫',
      notes: 'ノート',
      forms: 'フォーム',
      charts: 'チャート',
      tasks: 'タスク',
      settings: '設定',
      reader: 'リーダー',
    },
    replayTitle: 'セッション記録と再現',
    replayHint: 'Slime FNV-1a64 チェックサムによる決定論的 SLU1 イベントログ。',
    events: '件',
    checksum: 'チェックサム',
    verified: '再現を検証済み',
    mismatch: '再現不一致',
  },
});

export function normalizeDigits(value) {
  return String(value).trim()
    .replace(/[٠-٩]/gu, d => String(d.charCodeAt(0) - 1632))
    .replace(/[۰-۹]/gu, d => String(d.charCodeAt(0) - 1776));
}

export function applyLocale(lang) {
  const loc = LOCALES[lang] ?? LOCALES.en;
  document.documentElement.lang = loc.lang;
  document.documentElement.dir = loc.dir;
  return loc;
}
