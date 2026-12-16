(() => {
  const code = document.querySelector('[data-highlight-path]');
  if (!code || !window.hljs) return;

  const name = code.dataset.highlightPath.split('/').pop().toLowerCase();
  const extension = name.split('.').pop();
  const overrides = {
    dockerfile: 'dockerfile', 'cargo.lock': 'ini', toml: 'ini', tsx: 'typescript',
    jsx: 'javascript', h: 'c', hpp: 'cpp', zsh: 'bash',
  };
  const language = Object.hasOwn(overrides, name) ? overrides[name]
    : Object.hasOwn(overrides, extension) ? overrides[extension] : extension;
  if (hljs.getLanguage(language)) {
    code.classList.add(`language-${language}`);
    hljs.highlightElement(code);
  }
})();
