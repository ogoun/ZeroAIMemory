// The PDF sandbox has an opaque origin. Read only these two preferences
// from the parent-provided URL. No cookies or storage access.
const args = new URLSearchParams(location.search);
const root = document.documentElement;
root.lang = args.get('lang') === 'ru' ? 'ru' : 'en';
root.dataset.theme = args.get('theme') === 'dark' ? 'dark' : 'light';
if (root.lang === 'ru') document.addEventListener('DOMContentLoaded', () => {
  for (const key of ['aria-label', 'placeholder', 'title', 'text']) {
    const data = 'data-ru-' + key;
    for (const el of document.querySelectorAll('[' + data + ']')) {
      if (key === 'text') el.textContent = el.getAttribute(data);
      else el.setAttribute(key, el.getAttribute(data));
    }
  }
});
