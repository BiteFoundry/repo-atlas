// Lightweight reactive UI language state (KO / EN), persisted in localStorage.
import { createSignal } from 'solid-js';

export type Lang = 'ko' | 'en';

function initialLang(): Lang {
  try {
    const v = localStorage.getItem('repo-atlas-lang');
    if (v === 'ko' || v === 'en') return v;
  } catch { /* private or file storage */ }
  return document.documentElement.lang === 'en' ? 'en' : 'ko';
}

export const [lang, setLangSignal] = createSignal<Lang>(initialLang());
export const isEn = (): boolean => lang() === 'en';
export const tr = (ko: string, en: string): string => (lang() === 'en' ? en : ko);

export function toggleLang(): void {
  const next: Lang = lang() === 'en' ? 'ko' : 'en';
  setLangSignal(next);
  document.documentElement.lang = next;
  try { localStorage.setItem('repo-atlas-lang', next); } catch { /* private or file storage */ }
}
