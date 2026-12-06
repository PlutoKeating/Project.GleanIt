// Runs before CSS and hydration, including on a direct visit to a document.
(() => {
  const key = 'gleanit.website.theme';
  const root = document.documentElement;
  function save(choice) {
    try {
      localStorage.setItem(key, choice);
    } catch { /* Storage disabled: keep this page's choice. */ }
  }
  function apply(value) {
    const light = value === 'morning';
    root.dataset.theme = light ? 'light' : 'dark';
    root.dataset.themeChoice = light ? 'morning' : 'dark';
    document.querySelector('.site-theme')?.setAttribute('aria-pressed', String(light));
  }
  let stored;
  try {
    stored = localStorage.getItem(key);
  } catch { /* Use dark on first paint. */ }
  apply(stored);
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
  });
})();
