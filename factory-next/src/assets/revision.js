const filter = document.querySelector('#revision-file-search');
filter?.addEventListener('input', () => {
  const query = filter.value.toLowerCase();
  for (const row of document.querySelectorAll('.revision-changes nav li')) {
    row.hidden = !row.textContent.toLowerCase().includes(query);
  }
});
(() => {
  const viewport = document.querySelector('.file-browser-code');
  const code = viewport?.querySelector('code');
  if (!code) return;

  const source = code.textContent;
  const search = document.querySelector('.file-browser-search');
  const input = search.querySelector('input');
  const output = search.querySelector('output');
  const [previous, next] = search.querySelectorAll('button');
  let matches = [];
  let current = 0;

  function showMatch(scroll) {
    CSS.highlights.delete('review-file-match');
    const match = matches[current];
    if (!match) return;

    const range = document.createRange();
    const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
    const end = match.index + match[0].length;
    let offset = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const limit = offset + node.length;
      if (offset <= match.index && match.index < limit) {
        range.setStart(node, match.index - offset);
      }
      if (limit >= end) {
        range.setEnd(node, end - offset);
        break;
      }
      offset = limit;
    }
    CSS.highlights.set('review-file-match', new Highlight(range));
    if (!scroll) return;

    const bounds = viewport.getBoundingClientRect();
    const hit = range.getBoundingClientRect();
    const gutter = viewport.querySelector('.file-browser-lines')?.offsetWidth ?? 0;
    if (hit.top < bounds.top || hit.bottom > bounds.top + viewport.clientHeight) {
      viewport.scrollTop += hit.top - bounds.top - viewport.clientHeight / 2;
    }
    if (hit.left < bounds.left + gutter || hit.right > bounds.left + viewport.clientWidth) {
      viewport.scrollLeft += hit.left - bounds.left - gutter - 16;
    }
  }

  function update(scroll) {
    output.textContent = matches.length ? `${current + 1} of ${matches.length}`
      : input.value ? 'No matches' : '';
    showMatch(scroll);
  }

  if (window.Highlight && CSS.highlights) {
    search.hidden = false;
    input.addEventListener('input', () => {
      const literal = input.value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      matches = literal ? Array.from(source.matchAll(new RegExp(literal, 'giu'))) : [];
      current = 0;
      previous.disabled = next.disabled = matches.length < 2;
      update(true);
    });
    const move = (direction) => {
      if (!matches.length) return;
      current = (current + direction + matches.length) % matches.length;
      update(true);
    };
    search.addEventListener('submit', (event) => {
      event.preventDefault();
      move(event.submitter === previous ? -1 : 1);
    });
    input.addEventListener('keydown', (event) => {
      if (event.key !== 'Enter' || event.isComposing) return;
      event.preventDefault();
      move(event.shiftKey ? -1 : 1);
    });
  }

  if (!code.dataset.highlightPath || !window.Worker) return;
  const worker = new Worker('/revision-highlight.js');
  const timer = setTimeout(() => worker.terminate(), 5000);
  const stop = () => {
    clearTimeout(timer);
    worker.terminate();
  };
  worker.onmessage = ({ data }) => {
    stop();
    if (!data) return;
    // Highlight.js escapes source text before adding markup for recognized tokens.
    code.innerHTML = data;
    if (matches.length) showMatch(false);
  };
  worker.onerror = stop;
  worker.postMessage({ path: code.dataset.highlightPath, source });
})();
