for (const list of document.querySelectorAll('[data-history]')) {
  const pageSize = Number(list.dataset.pageSize || 5);
  const rows = Array.from(list.children);
  if (rows.length <= pageSize) continue;

  const pageCount = Math.ceil(rows.length / pageSize);
  const selected = rows.findIndex(row => row.querySelector('[aria-current="page"]'));
  let page = selected < 0 ? 0 : Math.floor(selected / pageSize);

  const controls = document.createElement('nav');
  controls.className = 'history-pagination';
  controls.setAttribute('aria-label', `${list.dataset.history} pagination`);
  const button = (label, step) => {
    const control = document.createElement('button');
    control.type = 'button';
    control.className = 'btn';
    control.dataset.variant = 'outline';
    control.dataset.size = 'sm';
    control.textContent = label;
    control.addEventListener('click', () => {
      const next = page + step;
      if (next >= 0 && next < pageCount) {
        page = next;
        render();
      }
    });
    return control;
  };
  const newer = button('Newer', -1);
  const older = button('Older', 1);
  const range = document.createElement('span');
  range.className = 'review-meta';
  range.setAttribute('role', 'status');

  function render() {
    const start = page * pageSize;
    const end = Math.min(start + pageSize, rows.length);
    rows.forEach((row, i) => { row.hidden = i < start || i >= end; });
    newer.setAttribute('aria-disabled', String(page === 0));
    older.setAttribute('aria-disabled', String(page === pageCount - 1));
    range.textContent = `${start + 1}–${end} of ${rows.length}`;
  }

  controls.append(newer, range, older);
  list.after(controls);
  render();
}

document.addEventListener('click', async event => {
    const button = event.target.closest('button[data-copy]');
    if (!button) return;
    const field = document.getElementById(button.dataset.copy);
    const status = button.parentElement.querySelector(':scope > [role="status"]');
    try {
      await navigator.clipboard.writeText(field.value);
      status.textContent = 'Copied.';
    } catch {
      // Private HTTP review hosts may not have the Clipboard API.
      const details = field.closest('details');
      if (details) details.open = true;
      const wasHidden = field.hidden;
      field.hidden = false;
      field.focus();
      field.select();
      const copied = document.execCommand('copy');
      if (copied && wasHidden) {
        field.hidden = true;
        button.focus();
      }
      status.textContent = copied ? 'Copied.' : 'Press Ctrl+C or ⌘C to copy.';
    }
});

const comparison = document.querySelector('.compare-range select');
comparison?.addEventListener('change', () => comparison.form.requestSubmit());

function revealFile() {
  const target = document.getElementById(location.hash.slice(1));
  const file = target?.closest('details.diff-file');
  if (file) {
    file.open = true;
    file.scrollIntoView();
  }
}
revealFile();
window.addEventListener('hashchange', revealFile);
