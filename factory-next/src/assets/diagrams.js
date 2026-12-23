const darkDiagram = matchMedia('(prefers-color-scheme: dark)').matches;
mermaid.initialize({
  startOnLoad: false,
  securityLevel: 'strict',
  htmlLabels: false,
  suppressErrorRendering: true,
  maxTextSize: 16384,
  maxEdges: 200,
  theme: 'base',
  look: 'classic',
  themeCSS: `
    .node > rect.basic.label-container, .cluster > rect {
      rx: 6px;
      ry: 6px;
    }
  `,
  themeVariables: {
    darkMode: darkDiagram,
    background: darkDiagram ? '#14181e' : '#f5f7fa',
    primaryColor: darkDiagram ? '#252d38' : '#ffffff',
    primaryTextColor: darkDiagram ? '#e6eaf0' : '#202733',
    primaryBorderColor: darkDiagram ? '#738396' : '#7b8b9e',
    lineColor: darkDiagram ? '#a5b1c2' : '#526174',
    clusterBkg: darkDiagram ? '#1c222b' : '#edf1f6',
    clusterBorder: darkDiagram ? '#738396' : '#7b8b9e',
    titleColor: darkDiagram ? '#e6eaf0' : '#202733',
    edgeLabelBackground: darkDiagram ? '#14181e' : '#f5f7fa',
    fontFamily: 'system-ui, sans-serif',
  },
});

let diagramId = 0;
async function renderReviewDiagrams(blocks, label, limit) {
  blocks = Array.from(blocks).slice(0, limit);
  for (const [offset, code] of blocks.entries()) {
    const index = ++diagramId;
    const source = code.textContent;
    try {
      const { svg } = await mermaid.render(`plan-diagram-${index}`, source);
      const diagram = document.createElement('figure');
      diagram.className = 'plan-diagram';
      const description = `${label} ${offset + 1}`;
      const caption = document.createElement('figcaption');
      caption.textContent = label;
      const hint = document.createElement('span');
      hint.className = 'plan-diagram-hint';
      hint.textContent = 'Scroll to explore';
      hint.id = `plan-diagram-hint-${index}`;
      hint.hidden = true;
      const fit = document.createElement('button');
      fit.type = 'button';
      fit.textContent = 'Fit to view';
      fit.setAttribute('aria-pressed', 'false');
      const viewport = document.createElement('div');
      viewport.className = 'plan-diagram-viewport';
      viewport.dataset.theme = darkDiagram ? 'dark' : 'light';
      viewport.tabIndex = 0;
      viewport.setAttribute('role', 'group');
      viewport.setAttribute('aria-label', description);
      const image = document.createElement('img');
      image.alt = description;
      // Mermaid's responsive SVG width can shrink the labels. Use its drawing dimensions instead.
      const drawing = new DOMParser().parseFromString(svg, 'image/svg+xml').documentElement;
      const bounds = drawing.viewBox?.baseVal;
      if (bounds?.width > 0) {
        image.width = Math.ceil(bounds.width);
        image.height = Math.ceil(bounds.height);
      }
      image.src = `data:image/svg+xml,${encodeURIComponent(svg)}`;
      fit.addEventListener('click', () => {
        const fitted = viewport.classList.toggle('is-fitted');
        fit.setAttribute('aria-pressed', String(fitted));
      });
      caption.append(hint, fit);
      viewport.append(image);
      const resize = new ResizeObserver(() => {
        hint.hidden = viewport.scrollWidth <= viewport.clientWidth && viewport.scrollHeight <= viewport.clientHeight;
        if (hint.hidden) viewport.removeAttribute('aria-describedby');
        else viewport.setAttribute('aria-describedby', hint.id);
      });
      resize.observe(viewport);
      resize.observe(image);
      const details = document.createElement('details');
      const summary = document.createElement('summary');
      summary.textContent = 'Diagram source';
      const block = code.parentElement;
      block.replaceWith(diagram);
      details.append(summary, block);
      diagram.append(caption, viewport, details);
    } catch {
      const notice = document.createElement('p');
      notice.className = 'review-meta';
      notice.textContent = 'Could not render this Mermaid diagram. Showing its source.';
      code.parentElement.before(notice);
    }
  }
}

renderReviewDiagrams(document.querySelectorAll('.plan-markdown pre > code.language-mermaid'), 'Plan diagram', 10);
