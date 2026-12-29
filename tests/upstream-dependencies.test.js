const test = require('node:test');
const assert = require('node:assert/strict');
const { isGithubApiUrl, requestHeaders, fetchJson } = require('../scripts/check-upstream-dependencies');

test('GitHub API origin check accepts only exact https://api.github.com', () => {
  for (const url of [
    'https://api.github.com',
    'https://api.github.com/',
    'https://api.github.com/repos/k0valik/Gegenschlag/releases/latest',
    'https://API.GITHUB.COM/repos/k0valik/Gegenschlag',
    'https://api.github.com:443/repos/k0valik/Gegenschlag',
    'https://api.github.com/repos/x?per_page=1#frag'
  ]) {
    assert.equal(isGithubApiUrl(url), true, url);
  }
  for (const url of [
    'http://api.github.com/repos/x',
    'https://api.github.com.evil.example/repos/x',
    'https://api.github.com.evil.example:443/repos/x',
    'https://evil.example/https://api.github.com/repos/x',
    'https://sub.api.github.com/repos/x',
    'https://api.github.com@evil.example/repos/x',
    'https://user:pass@api.github.com/repos/x',
    'https://api.github.com:444/repos/x',
    'https://api.github.com./repos/x',
    'https://api.github.com%2eevil.example/repos/x',
    'javascript:https://api.github.com',
    '//api.github.com/repos/x',
    '/repos/x',
    '',
    null,
    undefined,
    123
  ]) {
    assert.equal(isGithubApiUrl(url), false, String(url));
  }
});

test('Authorization is attached only for the exact GitHub API origin', () => {
  const token = 'test-token-not-real';
  const apiHeaders = requestHeaders('https://api.github.com/repos/k0valik/Gegenschlag', {}, token);
  assert.equal(apiHeaders.Authorization, `Bearer ${token}`);
  assert.equal(requestHeaders('https://api.github.com:443/repos/x', {}, token).Authorization, `Bearer ${token}`);
  for (const url of [
    'https://api.github.com.evil.example/repos/x',
    'https://api.github.com@evil.example/repos/x',
    'https://user:pass@api.github.com/repos/x',
    'http://api.github.com/repos/x',
    'https://sub.api.github.com/repos/x',
    'https://api.github.com:444/repos/x',
    'https://api.github.com./repos/x',
    'https://registry.npmjs.org/parse5/latest'
  ]) {
    assert.equal(requestHeaders(url, {}, token).Authorization, undefined, url);
  }
  assert.equal(requestHeaders('https://api.github.com/repos/x', {}, '').Authorization, undefined);
});

test('fetchJson sends the token only to the real API and keeps explicit headers working', async () => {
  const calls = [];
  const fakeFetch = async (url, options) => {
    calls.push({ url, options });
    return { ok: true, json: async () => ({ url }) };
  };
  const token = 'test-token-not-real';
  await fetchJson('https://api.github.com/repos/x', { Accept: 'application/vnd.github+json' }, { token, fetch: fakeFetch });
  await fetchJson('https://api.github.com.evil.example/repos/x', {}, { token, fetch: fakeFetch });
  await fetchJson('https://api.github.com.evil.example/repos/x', {}, { token: '', fetch: fakeFetch });
  assert.equal(calls.length, 3);
  assert.equal(calls[0].options.headers.Authorization, `Bearer ${token}`);
  assert.equal(calls[0].options.headers.Accept, 'application/vnd.github+json');
  assert.equal(calls[0].options.headers['User-Agent'], 'gegenschlag-upstream-watch');
  assert.equal(calls[1].options.headers.Authorization, undefined);
  assert.equal(calls[2].options.headers.Authorization, undefined);
  await assert.rejects(
    fetchJson('https://api.github.com/repos/x', {}, { token, fetch: async () => ({ ok: false, status: 403, json: async () => ({}) }) }),
    /HTTP 403/
  );
});
