(() => {
  const code = document.querySelector('[data-highlight-path]');
  if (!code || !window.Worker) return;

  const worker = new Worker('/assets/review-files-worker.js');
  const timer = setTimeout(() => worker.terminate(), 5000);
  const stop = () => {
    clearTimeout(timer);
    worker.terminate();
  };
  worker.onmessage = ({ data }) => {
    stop();
    // Highlight.js escapes source text before adding markup for recognized tokens.
    if (data) code.innerHTML = data;
  };
  worker.onerror = stop;
  worker.postMessage({ path: code.dataset.highlightPath, source: code.textContent });
})();
