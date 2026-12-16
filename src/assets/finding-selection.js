document.addEventListener('click', event => {
  const button = event.target.closest('button[data-pickup]');
  if (!button) return;

  const row = button.closest('[data-group]');
  const input = row.querySelector('input[type="hidden"]');
  const included = document.getElementById('included-findings');
  const excluded = document.getElementById('excluded-findings');
  const excludedList = excluded.querySelector('ul');
  const dismiss = !input.disabled;
  const next = dismiss && (row.nextElementSibling?.querySelector('[data-pickup]') || row.previousElementSibling?.querySelector('[data-pickup]'));
  if (dismiss) {
    excludedList.append(row);
  } else {
    const following = [...included.children].find(item => Number(item.dataset.group) > Number(row.dataset.group));
    included.insertBefore(row, following ?? null);
  }
  input.disabled = dismiss;
  button.textContent = dismiss ? 'Undo' : '×';
  button.title = dismiss ? 'Restore to requested changes' : 'Exclude from requested changes';
  button.setAttribute('aria-label', `${button.title}: ${button.dataset.title}`);
  const count = excludedList.children.length;
  excluded.querySelector('[data-excluded-count]').textContent = count;
  included.hidden = included.children.length === 0;
  excluded.hidden = count === 0;
  document.getElementById('finding-selection-status').textContent = dismiss
    ? 'Finding excluded. Undo is available under Excluded.' : 'Finding restored.';
  (dismiss ? next || excluded.querySelector('summary') : button).focus();
});
