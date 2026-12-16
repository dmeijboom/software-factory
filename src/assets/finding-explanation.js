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
    result.textContent = await response.text();
    if (!response.ok) button.disabled = false;
  } catch {
    result.textContent = 'Could not load the explanation. Try again.';
    button.disabled = false;
  }
});
