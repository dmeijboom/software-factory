const list = document.querySelector('#room-runs');
const live = document.querySelector('#room-live');
const stream = new EventSource('/room/events');
let timer;
let loading = false;
let pending = false;
let signedOut = false;

function schedule() {
  if (timer || signedOut) return;
  timer = setTimeout(refresh, 400);
}

async function refresh() {
  timer = undefined;
  if (loading) {
    pending = true;
    return;
  }
  loading = true;
  try {
    const response = await fetch('/room/runs');
    if (response.status === 401) {
      signedOut = true;
      clearInterval(poll);
      stream.close();
      live.textContent = 'Session expired. Reload to sign in.';
    } else if (response.ok) {
      const markup = await response.text();
      if (list.innerHTML !== markup) {
        const focusedLink = list.contains(document.activeElement) && document.activeElement.getAttribute('href');
        list.innerHTML = markup;
        if (focusedLink) {
          Array.from(list.querySelectorAll('a')).find(link => link.getAttribute('href') === focusedLink)?.focus();
        }
      }
      live.textContent = stream.readyState === EventSource.OPEN ? 'Live' : 'Reconnecting…';
    } else {
      live.textContent = 'Fabro unavailable. Retrying…';
    }
  } catch {
    live.textContent = 'Connection lost. Retrying…';
  } finally {
    loading = false;
    if (pending) {
      pending = false;
      schedule();
    }
  }
}

stream.addEventListener('open', schedule);
stream.addEventListener('refresh', schedule);
stream.addEventListener('error', () => {
  if (!signedOut) live.textContent = 'Reconnecting…';
  schedule();
});
const poll = setInterval(schedule, 20000);
