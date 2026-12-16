import { expect, test } from 'bun:test';
import { RELEASES } from '../src/changelog/index.ts';
import { handle } from '../src/worker.ts';

test('/changelog renders the release index newest-first and links every post', async () => {
  const res = handle(new Request('https://x/changelog'))!;
  expect(res.status).toBe(200);
  expect(res.headers.get('content-type')).toBe('text/html; charset=utf-8');
  const html = await res.text();
  expect(html).toContain('<h1 id="changelog-title">Changelog</h1>');
  for (const post of RELEASES) {
    expect(html).toContain(`href="/changelog/${post.slug}"`);
    expect(html).toContain(post.title);
  }
  const v11Pos = html.indexOf('href="/changelog/v0.11"');
  const v10Pos = html.indexOf('href="/changelog/v0.10"');
  const v09Pos = html.indexOf('href="/changelog/v0.9"');
  const v08Pos = html.indexOf('href="/changelog/v0.8"');
  expect(v11Pos).toBeGreaterThan(-1);
  expect(v10Pos).toBeGreaterThan(v11Pos);
  expect(v09Pos).toBeGreaterThan(v10Pos);
  expect(v08Pos).toBeGreaterThan(v09Pos);
});

test('/changelog/:slug renders each release post with install command, OG tags, TOC, and adjacent pager', async () => {
  for (const post of RELEASES) {
    const res = handle(new Request(`https://x/changelog/${post.slug}`))!;
    expect(res.status).toBe(200);
    const html = await res.text();
    expect(html).toContain(`<h1 id="post-title">${post.title}</h1>`);
    expect(html).toContain(`semguard ${post.version}`);
    expect(post.ogImage).toBe(`https://semguard.leostera.dev/og/${post.slug}.png`);
    expect(html).toContain(`<meta property="og:image" content="${post.ogImage}">`);
    expect(html).toContain('<meta name="twitter:card" content="summary_large_image">');
    for (const sec of post.sections) {
      expect(html).toContain(`id="${sec.id}"`);
    }
    // Strict CSP: zero inline event handlers or style attributes.
    expect(html).not.toMatch(/\sonclick=|\sstyle="/);
  }

  const v11 = await handle(new Request('https://x/changelog/v0.11'))!.text();
  expect(v11).toContain('crates-io-auth-action');
  expect(v11).toContain('href="/changelog/v0.10"');

  const v10 = await handle(new Request('https://x/changelog/v0.10'))!.text();
  expect(v10).toContain('upload-sarif@v3');
  expect(v10).toContain('href="/changelog/v0.11"');
  expect(v10).toContain('href="/changelog/v0.9"');

  const v09 = await handle(new Request('https://x/changelog/v0.9'))!.text();
  expect(v09).toContain('Linux kernel v6.14');
  expect(v09).toContain('href="/changelog/v0.10"');
  expect(v09).toContain('href="/changelog/v0.8"');
});

test('/changelog canonicalizes trailing slashes and full semver aliases via 301', () => {
  const cases: readonly (readonly [string, string])[] = [
    ['/changelog/', '/changelog'],
    ['/changelog/v0.11/', '/changelog/v0.11'],
    ['/changelog/v0.11.0', '/changelog/v0.11'],
    ['/changelog/0.11', '/changelog/v0.11'],
    ['/changelog/v0.10/', '/changelog/v0.10'],
    ['/changelog/v0.10.0', '/changelog/v0.10'],
    ['/changelog/0.10', '/changelog/v0.10'],
    ['/changelog/v0.9/', '/changelog/v0.9'],
    ['/changelog/v0.9.0', '/changelog/v0.9'],
    ['/changelog/0.9', '/changelog/v0.9'],
    ['/changelog/0.8.0', '/changelog/v0.8'],
  ];
  for (const [from, to] of cases) {
    const res = handle(new Request(`https://x${from}`))!;
    expect(res.status).toBe(301);
    expect(res.headers.get('location')).toBe(to);
  }
});

test('/changelog returns 404 for unknown releases, 405 on POST, and empty body on HEAD', async () => {
  const missing = handle(new Request('https://x/changelog/v99.0'))!;
  expect(missing.status).toBe(404);
  expect(await missing.text()).toContain('Release not found');

  const post = handle(new Request('https://x/changelog', { method: 'POST' }))!;
  expect(post.status).toBe(405);
  expect(post.headers.get('allow')).toBe('GET, HEAD');

  const head = handle(new Request('https://x/changelog/v0.9', { method: 'HEAD' }))!;
  expect(head.status).toBe(200);
  expect(await head.text()).toBe('');
});

test('homepage and /llms.txt link to /changelog', async () => {
  const home = await handle(new Request('https://x/'))!.text();
  expect(home).toContain('href="/changelog">changelog</a>');

  const llms = await handle(new Request('https://x/llms.txt'))!.text();
  expect(llms).toContain('https://semguard.leostera.dev/changelog');
});
