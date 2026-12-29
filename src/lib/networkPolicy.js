// Central URL/host validation for the app's network-touching features.
// Keep every destination explicit: official Valve/Steam/GitHub endpoints are trusted, while
// redirect and asset URLs must stay inside their expected origin/prefix.
const STEAM_IMAGE_HOSTS = ['steamstatic.com', 'steamcdn-a.akamaihd.net', 'steamcommunity-a.akamaihd.net', 'steamuserimages-a.akamaihd.net'];
const GITHUB_RELEASE_CDN_HOSTS = [
  'github.com',
  'objects.githubusercontent.com',
  'release-assets.githubusercontent.com',
  'github-releases.githubusercontent.com'
];
const STEAM_WEB_HOSTS = ['steamcommunity.com', 'steampowered.com'];
const HLTV_WEB_HOSTS = ['hltv.org', 'www.hltv.org'];
const VALVE_REPLAY_HOST = /^replay\d*\.valve\.net$/i;

function hostMatches(hostname, suffixes) {
  const host = String(hostname || '').toLowerCase();
  return suffixes.some(suffix => host === suffix || host.endsWith(`.${suffix}`));
}

function parseHttpsUrl(value) {
  if (typeof value !== 'string' || !value || /[\\\s]/.test(value)) return null;
  let parsed;
  try {
    parsed = new URL(value);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'https:' || !parsed.hostname || parsed.username || parsed.password) return null;
  return parsed;
}

function hasRawTraversal(value) {
  const rawPath = String(value).split(/[?#]/, 1)[0];
  return /(?:^|[\\/])\.\.(?:[\\/]|$)/.test(rawPath) || /(?:%2e|%5c)/i.test(rawPath);
}

function isValveReplayUrl(value) {
  const parsed = parseHttpsUrl(value);
  if (!parsed || hasRawTraversal(value)) return false;
  if (!VALVE_REPLAY_HOST.test(parsed.hostname)) return false;
  if (parsed.search || parsed.hash) return false;
  return /^\/730\/[A-Za-z0-9_.-]+\.dem(?:\.bz2)?$/.test(parsed.pathname) && !parsed.pathname.includes('..');
}

function isSteamImageUrl(value) {
  const parsed = parseHttpsUrl(value);
  if (!parsed) return false;
  return hostMatches(parsed.hostname, STEAM_IMAGE_HOSTS);
}

function isSteamWebUrl(value) {
  const parsed = parseHttpsUrl(value);
  return !!parsed && hostMatches(parsed.hostname, STEAM_WEB_HOSTS);
}

function isHltvWebUrl(value) {
  const parsed = parseHttpsUrl(value);
  return !!parsed && HLTV_WEB_HOSTS.includes(parsed.hostname.toLowerCase());
}

function isHelpSteamReceiptUrl(value) {
  const parsed = parseHttpsUrl(value);
  return !!parsed && parsed.hostname.toLowerCase() === 'help.steampowered.com';
}

function isGitHubReleaseAssetUrl(value, { repo, tag, fileName } = {}) {
  if (typeof repo !== 'string' || !/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) return false;
  if (typeof tag !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(tag)) return false;
  if (typeof fileName !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(fileName)) return false;
  const parsed = parseHttpsUrl(value);
  if (!parsed || hasRawTraversal(value)) return false;
  if (parsed.hostname.toLowerCase() !== 'github.com') return false;
  if (parsed.search || parsed.hash) return false;
  const expected = `/${repo}/releases/download/${tag}/${fileName}`;
  return parsed.pathname === expected;
}

function isGitHubReleasePageUrl(value, { repo, tag } = {}) {
  if (typeof repo !== 'string' || !/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) return false;
  if (tag !== undefined && (typeof tag !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(tag))) return false;
  const parsed = parseHttpsUrl(value);
  if (!parsed || hasRawTraversal(value)) return false;
  if (parsed.hostname.toLowerCase() !== 'github.com') return false;
  if (parsed.search || parsed.hash) return false;
  if (tag !== undefined) return parsed.pathname === `/${repo}/releases/tag/${tag}`;
  return new RegExp(`^/${repo.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}/releases/tag/[A-Za-z0-9][A-Za-z0-9._-]*$`).test(parsed.pathname);
}

function isGitHubReleaseRedirectUrl(value, { repo, tag, fileName } = {}) {
  if (isGitHubReleaseAssetUrl(value, { repo, tag, fileName })) return true;
  const parsed = parseHttpsUrl(value);
  if (!parsed || hasRawTraversal(value)) return false;
  if (!GITHUB_RELEASE_CDN_HOSTS.includes(parsed.hostname.toLowerCase())) return false;
  if (parsed.hostname.toLowerCase() === 'github.com') return false;
  if (parsed.pathname.length <= 1) return false;
  return !String(value).toLowerCase().includes('releases/latest');
}

module.exports = {
  STEAM_IMAGE_HOSTS,
  GITHUB_RELEASE_CDN_HOSTS,
  STEAM_WEB_HOSTS,
  HLTV_WEB_HOSTS,
  hostMatches,
  parseHttpsUrl,
  isValveReplayUrl,
  isSteamImageUrl,
  isSteamWebUrl,
  isHltvWebUrl,
  isHelpSteamReceiptUrl,
  isGitHubReleaseAssetUrl,
  isGitHubReleasePageUrl,
  isGitHubReleaseRedirectUrl
};
