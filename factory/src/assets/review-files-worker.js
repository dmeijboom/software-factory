importScripts('/assets/highlight.js');

self.onmessage = ({ data: { path, source } }) => {
  const name = path.split('/').pop().toLowerCase();
  const extension = name.split('.').pop();
  const overrides = {
    dockerfile: 'dockerfile', 'cargo.lock': 'ini', toml: 'ini', tsx: 'typescript',
    jsx: 'javascript', h: 'c', hpp: 'cpp', zsh: 'bash',
  };
  const language = Object.hasOwn(overrides, name) ? overrides[name]
    : Object.hasOwn(overrides, extension) ? overrides[extension] : extension;
  const result = hljs.getLanguage(language) && hljs.highlight(source, { language }).value;
  self.postMessage(result || null);
};
