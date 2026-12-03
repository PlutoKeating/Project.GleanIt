// Runs before CSS and hydration, including on a direct visit to a document.
(() => {
  const key = 'gleanit.website.theme';
  const legacyKey = 'gleanit.theme';
  const root = document.documentElement;
  function save(choice, removeLegacy = false) {
    try {
      localStorage.setItem(key, choice);
      if (removeLegacy) localStorage.removeItem(legacyKey);
    } catch { /* Storage disabled: keep this page's choice. */ }
  }
  function apply(value) {
    const light = value === 'light' || value === 'morning';
    root.dataset.theme = light ? 'light' : 'dark';
    root.dataset.themeChoice = light ? 'morning' : 'dark';
    document.querySelector('.site-theme')?.setAttribute('aria-pressed', String(light));
  }
  let stored;
  let fromLegacy = false;
  try {
    stored = localStorage.getItem(key);
    if (stored === null) {
      stored = localStorage.getItem(legacyKey);
      fromLegacy = stored !== null;
    }
  } catch { /* Use dark on first paint. */ }
  apply(stored);
  if (stored === 'light' || fromLegacy) save(root.dataset.themeChoice, fromLegacy);
  document.addEventListener('DOMContentLoaded', () => apply(root.dataset.themeChoice), { once: true });
  document.addEventListener('mousedown', event => {
    if (event.target.closest?.('.site-theme')) event.preventDefault(); // Keep the reader's focus and selection.
  });
  document.addEventListener('click', event => {
    if (!event.target.closest?.('.site-theme')) return;
    apply(root.dataset.themeChoice === 'dark' ? 'morning' : 'dark');
    save(root.dataset.themeChoice);
  });
  addEventListener('storage', event => {
    if (event.key === key || event.key === null) apply(event.newValue);
    if (event.key === legacyKey) {
      let canonical;
      try { canonical = localStorage.getItem(key); } catch { return; }
      if (canonical === null) {
        apply(event.newValue);
        save(root.dataset.themeChoice, true);
      }
    }
  });
})();
