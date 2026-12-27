// Canonical demo parser: the upstream `@laihoe/demoparser2` N-API package (pinned in package.json
// and the root lockfile). Compatibility/normalization belongs in parserAdapter.js; no vendored
// binary fallback is loaded here.
const parser = require('@laihoe/demoparser2');

let version = '';
try {
  version = String(require('@laihoe/demoparser2/package.json').version || '');
} catch {}

module.exports = parser;
module.exports.source = 'npm';
module.exports.version = version;
