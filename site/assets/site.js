"use strict";

// Copy buttons on code blocks.
for (const block of document.querySelectorAll("pre")) {
  if (!navigator.clipboard) break;
  const button = document.createElement("button");
  button.type = "button";
  button.className = "copy";
  button.textContent = "Copy";
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(block.querySelector("code").textContent.trimEnd());
      button.textContent = "Copied";
    } catch {
      button.textContent = "Press Ctrl+C";
    }
    setTimeout(() => (button.textContent = "Copy"), 1500);
  });
  block.append(button);
}

// On a small screen the page list starts closed.
const pageList = document.querySelector("nav details");
if (pageList && window.matchMedia("(max-width: 52rem)").matches) pageList.open = false;

// Search over a small index, loaded when first used.
const input = document.getElementById("search");
const results = document.getElementById("results");
let index = null;

function load() {
  index ??= fetch("search.json").then((r) => (r.ok ? r.json() : Promise.reject(r.status)));
  return index;
}

function matches(pages, words) {
  const found = [];
  for (const page of pages) {
    const title = page.title.toLowerCase();
    const text = page.text.toLowerCase();
    if (!words.every((w) => text.includes(w) || title.includes(w))) continue;
    const heading = page.headings.find((h) => words.every((w) => h.name.toLowerCase().includes(w)));
    const at = Math.max(0, text.indexOf(words[0]) - 40);
    found.push({
      score: (words.every((w) => title.includes(w)) ? 2 : 0) + (heading ? 1 : 0),
      url: heading ? `${page.url}#${heading.id}` : page.url,
      title: heading ? `${page.title}: ${heading.name}` : page.title,
      excerpt: page.text.slice(at, at + 110),
    });
  }
  return found.sort((a, b) => b.score - a.score).slice(0, 8);
}

function show(items, message) {
  results.replaceChildren();
  for (const item of items) {
    const li = document.createElement("li");
    const link = document.createElement("a");
    link.href = item.url;
    link.textContent = item.title;
    const excerpt = document.createElement("small");
    excerpt.textContent = item.excerpt;
    link.append(excerpt);
    li.append(link);
    results.append(li);
  }
  if (message) {
    const li = document.createElement("li");
    li.textContent = message;
    results.append(li);
  }
  results.hidden = false;
}

input.addEventListener("input", async () => {
  const words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.join("").length < 2) {
    results.hidden = true;
    return;
  }
  try {
    const found = matches(await load(), words);
    show(found, found.length ? "" : "No page matches. Try fewer or different words.");
  } catch {
    index = null;
    show([], "Search could not load. Use the page list instead.");
  }
});

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") results.hidden = true;
});
document.addEventListener("click", (event) => {
  if (!event.target.closest(".search")) results.hidden = true;
});
