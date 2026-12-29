// Parser-backed HTML-to-text and DOM inspection helpers for Steam-provided fragments.
// parse5 builds a real HTML tree once; callers read text/attributes/classes from the tree instead
// of stripping tags with regular expressions, so malformed or uppercase markup and entities are
// handled the way a browser sees them and entities are decoded exactly once.
'use strict';

const parse5 = require('parse5');

const SKIP_TAGS = new Set(['script', 'style', 'template']);
const BREAK_TAGS = new Set(['br', 'div', 'p', 'li']);
const BLOCK_BREAK_TAGS = new Set(['div', 'p', 'li']);
const SPACE = /[\s\u00a0]+/g;

function parseFragment(html) {
  return parse5.parseFragment(String(html == null ? '' : html));
}

function isElement(node) {
  return Boolean(node && typeof node.tagName === 'string');
}

function attrValue(node, name) {
  if (!isElement(node) || !Array.isArray(node.attrs)) return null;
  const wanted = String(name).toLowerCase();
  const attr = node.attrs.find(item => String(item.name).toLowerCase() === wanted);
  return attr ? String(attr.value ?? '') : null;
}

function classList(node) {
  const value = attrValue(node, 'class');
  if (!value) return [];
  return value.split(/[\t\n\f\r ]+/).filter(Boolean);
}

function hasClass(node, cls) {
  return classList(node).includes(cls);
}

// Depth-first walk over all element descendants (not the root itself).
function walkElements(node, visit) {
  for (const child of node.childNodes || []) {
    if (!isElement(child)) continue;
    visit(child);
    walkElements(child, visit);
  }
}

function findElements(node, match) {
  const found = [];
  walkElements(node, child => {
    if (match(child)) found.push(child);
  });
  return found;
}

function findFirstElement(node, match) {
  for (const child of node.childNodes || []) {
    if (!isElement(child)) continue;
    if (match(child)) return child;
    const nested = findFirstElement(child, match);
    if (nested) return nested;
  }
  return null;
}

// Flatten a node's children into ordered text/boundary events. Keeping enter/exit events for block
// elements lets callers slice at an element boundary (storeHistory's payment block) without
// re-serialising HTML.
function collectEvents(node, out = []) {
  for (const child of node.childNodes || []) {
    if (child.nodeName === '#text') {
      out.push({ type: 'text', value: String(child.value || '') });
      continue;
    }
    if (!isElement(child)) continue; // comments, doctype, etc. are not visible text
    const tag = child.tagName.toLowerCase();
    if (SKIP_TAGS.has(tag)) continue;
    out.push({ type: 'enter', node: child, tag });
    collectEvents(child, out);
    out.push({ type: 'exit', node: child, tag });
  }
  return out;
}

function collapseText(value) {
  return String(value || '')
    .replace(SPACE, ' ')
    .trim();
}

function eventsToText(events, start = 0, end = events.length) {
  let text = '';
  for (let i = start; i < end; i++) {
    const ev = events[i];
    if (ev.type === 'text') text += ev.value;
    else if (ev.type === 'enter' && BREAK_TAGS.has(ev.tag)) text += ' ';
    else if (ev.type === 'exit' && BLOCK_BREAK_TAGS.has(ev.tag)) text += ' ';
  }
  return collapseText(text);
}

function eventsToLines(events, start = 0, end = events.length) {
  let text = '';
  for (let i = start; i < end; i++) {
    const ev = events[i];
    if (ev.type === 'text') text += ev.value;
    else if (ev.type === 'enter' && BREAK_TAGS.has(ev.tag)) text += '\n';
    else if (ev.type === 'exit' && BLOCK_BREAK_TAGS.has(ev.tag)) text += '\n';
  }
  return text
    .split(/\r\n|\r|\n/)
    .map(collapseText)
    .filter(Boolean);
}

function htmlToText(html) {
  return eventsToText(collectEvents(parseFragment(html)));
}

function htmlToLines(html) {
  return eventsToLines(collectEvents(parseFragment(html)));
}

module.exports = {
  parseFragment,
  isElement,
  attrValue,
  classList,
  hasClass,
  walkElements,
  findElements,
  findFirstElement,
  collectEvents,
  collapseText,
  eventsToText,
  eventsToLines,
  htmlToText,
  htmlToLines
};
