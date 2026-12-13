(() => {
  "use strict";

  // Scrolls only the sidebar, never the page, and only when the link is out of view.
  function reveal(box, link) {
    if (!box || !link) return;
    const outer = box.getBoundingClientRect();
    const inner = link.getBoundingClientRect();
    if (inner.top >= outer.top && inner.bottom <= outer.bottom) return;
    box.scrollTop += inner.top - outer.top - (outer.height - inner.height) / 2;
  }

  const sidebar = document.querySelector(".docs-sidebar");
  reveal(sidebar, sidebar?.querySelector(".nav-item.active > a"));

  const toc = document.querySelector(".doc-toc");
  if (!toc) return;
  const sections = [];
  for (const link of toc.querySelectorAll('a[href^="#"]')) {
    let id;
    try { id = decodeURIComponent(link.getAttribute("href").slice(1)); } catch { continue; }
    const heading = document.getElementById(id);
    if (heading) sections.push({link, heading});
  }
  if (sections.length === 0) return;

  let current = null;
  let queued = false;
  function update() {
    queued = false;
    const root = document.documentElement;
    // A heading is current once it reaches the line an anchor jump leaves it on.
    const line = (parseFloat(getComputedStyle(root).scrollPaddingTop) || 0) + 8;
    let next = sections[0];
    for (const section of sections) {
      if (section.heading.getBoundingClientRect().top > line) break;
      next = section;
    }
    // A short last section never reaches that line, so the end of the page selects it.
    if (window.scrollY > 0 && window.innerHeight + window.scrollY >= root.scrollHeight - 2) {
      next = sections[sections.length - 1];
    }
    if (next === current) return;
    current?.link.removeAttribute("aria-current");
    next.link.setAttribute("aria-current", "location");
    current = next;
    reveal(toc, next.link);
  }
  function schedule() {
    if (queued) return;
    queued = true;
    requestAnimationFrame(update);
  }
  addEventListener("scroll", schedule, {passive: true});
  addEventListener("resize", schedule);
  addEventListener("hashchange", schedule);
  update();
})();
