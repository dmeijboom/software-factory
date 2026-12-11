mermaid.initialize({
  startOnLoad: false,
  securityLevel: 'strict',
  htmlLabels: false,
  suppressErrorRendering: true,
  maxTextSize: 16384,
  maxEdges: 200,
  theme: 'neutral',
});

(async () => {
  for (const [index, code] of Array.from(document.querySelectorAll('.plan-markdown pre > code.language-mermaid')).entries()) {
    if (index >= 10) break;
    const source = code.textContent;
    try {
      const { svg } = await mermaid.render(`plan-diagram-${index}`, source);
      const diagram = document.createElement('figure');
      diagram.className = 'plan-diagram';
      const image = document.createElement('img');
      image.alt = `Plan diagram ${index + 1}`;
      image.src = `data:image/svg+xml,${encodeURIComponent(svg)}`;
      const details = document.createElement('details');
      const summary = document.createElement('summary');
      summary.textContent = 'Diagram source';
      const block = code.parentElement;
      block.replaceWith(diagram);
      details.append(summary, block);
      diagram.append(image, details);
    } catch {
      const notice = document.createElement('p');
      notice.className = 'review-meta';
      notice.textContent = 'Could not render this Mermaid diagram. Showing its source.';
      code.parentElement.before(notice);
    }
  }
})();
