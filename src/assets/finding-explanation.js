let explanationDiagrams;
function loadExplanationDiagrams() {
  if (typeof renderReviewDiagrams === 'function') return Promise.resolve();
  const load = src => new Promise((resolve, reject) => {
    const script = document.createElement('script');
    script.src = src;
    script.onload = resolve;
    script.onerror = () => { script.remove(); reject(); };
    document.head.append(script);
  });
  return explanationDiagrams ??= (async () => {
    if (typeof mermaid === 'undefined') await load('/assets/mermaid.js');
    await load('/assets/diagrams.js');
  })().catch(error => { explanationDiagrams = undefined; throw error; });
}

document.addEventListener('submit', async event => {
  const form = event.target;
  if (!form.matches('.finding-explanation')) return;
  event.preventDefault();
  const button = form.querySelector('button');
  if (button.disabled) return;
  const result = document.getElementById(button.getAttribute('aria-controls'));
  button.disabled = true;
  result.textContent = 'Getting a simpler explanation…';
  try {
    const response = await fetch(form.action, {
      method: 'POST',
      body: new URLSearchParams(new FormData(form)),
    });
    const body = await response.text();
    if (!response.ok) {
      result.textContent = body;
      button.disabled = false;
      return;
    }
    result.innerHTML = body;
    const diagrams = result.querySelectorAll('pre > code.language-mermaid');
    if (diagrams.length) {
      try {
        await loadExplanationDiagrams();
        await renderReviewDiagrams(diagrams, 'Explanation diagram', 1);
      } catch {
        // The Markdown already shows the diagram source.
      }
    }
  } catch {
    result.textContent = 'Could not load the explanation. Try again.';
    button.disabled = false;
  }
});
