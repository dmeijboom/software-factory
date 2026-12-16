const checks = document.querySelector('#live-checks');
const status = document.querySelector('#live-checks-status');
const events = new EventSource(checks.dataset.events);

function update({ data, type }) {
  const { html, approval_ready } = JSON.parse(data);
  status.textContent = '';
  if (checks.innerHTML !== html) {
    const expanded = new Set([...checks.querySelectorAll('details[data-check-name][open]')].map(detail => detail.dataset.checkName));
    const active = document.activeElement;
    const focused = checks.contains(active) && active.matches('summary') ? active.parentElement.dataset.checkName : null;
    checks.innerHTML = html;
    if (focused && type === 'complete') {
      checks.querySelector('#finding-groups')?.focus({ preventScroll: true });
    }
    for (const detail of checks.querySelectorAll('details[data-check-name]')) {
      if (expanded.has(detail.dataset.checkName)) detail.open = true;
      if (focused === detail.dataset.checkName) detail.querySelector('summary').focus({ preventScroll: true });
    }
  }
  if (type === 'complete') {
    events.close();
    if (approval_ready) {
      const approval = document.querySelector('[data-enable-after-checks]');
      if (approval) approval.disabled = false;
    }
  }
}

events.addEventListener('checks', update);
events.addEventListener('complete', update);
events.onerror = () => {
  status.textContent = 'Check updates interrupted · showing the last snapshot';
};
