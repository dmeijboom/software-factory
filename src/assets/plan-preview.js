const plan = document.querySelector('.plan-document');
if (plan) {
  const preview = plan.querySelector('.plan-preview');
  const markdown = plan.querySelector('.plan-markdown');
  const toggle = plan.querySelector('.plan-toggle');
  let expanded = false;

  function render() {
    preview.dataset.truncated = '';
    const overflows = markdown.scrollHeight > markdown.clientHeight;
    const collapsed = overflows && !expanded;
    preview.toggleAttribute('data-truncated', collapsed);
    markdown.inert = collapsed;
    toggle.hidden = !overflows;
    toggle.setAttribute('aria-expanded', String(!collapsed));
    toggle.textContent = collapsed ? 'Show full plan' : 'Show less';
  }

  toggle.addEventListener('click', () => {
    expanded = !expanded;
    render();
    if (!expanded) toggle.scrollIntoView({ block: 'nearest' });
  });
  render();
  new ResizeObserver(render).observe(markdown);
}
