/**
 * HTML renderer for `/changelog` (index) and `/changelog/:slug` (editorial release posts).
 * Strict-CSP safe: zero inline scripts or style attributes.
 */
import { esc } from '../html.ts';
import type { PostBlock, PostSection, ReleasePost } from './types.ts';

export const REPO = 'https://github.com/leostera/semguard';
const SITE = 'https://semguard.leostera.dev';

const GITHUB_SVG = `<svg width="20" height="20" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M8 0.5a7.5 7.5 0 0 0-2.37 14.62c.38.07.52-.16.52-.36v-1.27c-2.1.46-2.54-1.01-2.54-1.01-.34-.87-.84-1.1-.84-1.1-.69-.47.05-.46.05-.46.76.05 1.16.78 1.16.78.68 1.16 1.78.83 2.21.63.07-.49.26-.83.48-1.02-1.68-.19-3.44-.84-3.44-3.73 0-.82.3-1.5.78-2.03-.08-.19-.34-.96.07-2 0 0 .64-.2 2.09.78a7.2 7.2 0 0 1 3.8 0c1.45-.98 2.09-.78 2.09-.78.41 1.04.15 1.81.07 2 .49.53.78 1.21.78 2.03 0 2.9-1.77 3.54-3.46 3.72.27.24.52.7.52 1.42v2.1c0 .2.14.44.52.36A7.5 7.5 0 0 0 8 0.5Z"/></svg>`;

/** Render safe inline prose (`code`, [label](href), **bold**, *italic*), escaping raw HTML. */
export function inline(text: string): string {
  const slots: string[] = [];
  const stash = (html: string): string => {
    const idx = slots.length;
    slots.push(html);
    return `\u0000SLOT${idx}\u0000`;
  };
  const withCode = text.replace(/`([^`]+)`/g, (_m, inner: string) => stash(`<code>${esc(inner)}</code>`));
  const withLinks = withCode.replace(
    /\[([^\]]+)\]\(((?:https:\/\/|\/)[^)\s]+)\)/g,
    (_m, label: string, href: string) => stash(`<a class="cl-link" href="${esc(href)}">${esc(label)}</a>`),
  );
  const formatted = esc(withLinks)
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    .replace(/\*([^*]+)\*/g, '<em>$1</em>');
  return formatted.replace(/\u0000SLOT(\d+)\u0000/g, (_m, idx: string) => slots[Number(idx)] ?? '');
}

function paintCode(code: string, lang: 'datalog' | 'toml' | 'yaml' | 'ts' | 'rust' | 'terminal'): string {
  const lines = code.split('\n');
  if (lang === 'terminal') {
    return lines
      .map((line) => {
        if (line.startsWith('$ ')) {
          return `<span class="cl-tok-prompt">$</span> <span class="cl-tok-cmd">${esc(line.slice(2))}</span>`;
        }
        if (line.trimStart().startsWith('#')) {
          return `<span class="cl-tok-dim">${esc(line)}</span>`;
        }
        if (/\bPASS\b|\bpassed\b|✓/.test(line)) {
          return `<span class="cl-tok-ok">${esc(line)}</span>`;
        }
        if (/\berror\[|\bFAIL\b/.test(line)) {
          return `<span class="cl-tok-err">${esc(line)}</span>`;
        }
        return esc(line);
      })
      .join('\n');
  }
  if (lang === 'datalog') {
    return lines
      .map((line) => {
        if (line.trimStart().startsWith('%') || line.trimStart().startsWith('#')) {
          return `<span class="cl-tok-dim">${esc(line)}</span>`;
        }
        return esc(line)
          .replace(/(&quot;[^&]*&quot;)/g, '<span class="cl-tok-str">$1</span>')
          .replace(/(:-|\bmatchesRegex\b|\bcount\b|\bmin\b|\bmax\b)/g, '<span class="cl-tok-kw">$1</span>');
      })
      .join('\n');
  }
  if (lang === 'toml' || lang === 'yaml') {
    return lines
      .map((line) => {
        if (line.trimStart().startsWith('#')) return `<span class="cl-tok-dim">${esc(line)}</span>`;
        if (lang === 'toml' && line.trimStart().startsWith('[')) {
          return `<span class="cl-tok-kw">${esc(line)}</span>`;
        }
        if (lang === 'yaml') {
          return esc(line).replace(/^(\s*-?\s*)([A-Za-z0-9_-]+:)/, '$1<span class="cl-tok-kw">$2</span>');
        }
        return esc(line).replace(/(&quot;[^&]*&quot;)/g, '<span class="cl-tok-str">$1</span>');
      })
      .join('\n');
  }
  return lines
    .map((line) => {
      if (line.trimStart().startsWith('//')) return `<span class="cl-tok-dim">${esc(line)}</span>`;
      return esc(line).replace(
        /\b(const|let|fn|pub|struct|enum|impl|import|export|from|return|async|await|if|else|type)\b/g,
        '<span class="cl-tok-kw">$1</span>',
      );
    })
    .join('\n');
}

function renderBlock(block: PostBlock): string {
  switch (block.kind) {
    case 'p':
      return `<p class="cl-p">${inline(block.text)}</p>`;
    case 'bullets':
      return `<ul class="cl-items">
        ${block.items.map((item) => `<li>${inline(item)}</li>`).join('\n        ')}
      </ul>`;
    case 'code': {
      const termCls = block.lang === 'terminal' ? ' cl-code-term' : '';
      const bar =
        block.caption || block.lang
          ? `<div class="cl-code-bar"><span>${block.caption ? inline(block.caption) : ''}</span><span class="cl-code-lang">${esc(block.lang)}</span></div>`
          : '';
      return `<figure class="cl-code${termCls}">${bar}<pre><code>${paintCode(block.code, block.lang)}</code></pre></figure>`;
    }
    case 'table': {
      const numeric = new Set(block.numericCols ?? []);
      const head = block.headers
        .map((h, i) => `<th scope="col"${numeric.has(i) ? ' class="cl-num"' : ''}>${esc(h)}</th>`)
        .join('');
      const body = block.rows
        .map((row) => {
          const cells = row
            .map((cell, i) => {
              if (i === 0) return `<th scope="row">${inline(cell)}</th>`;
              return `<td${numeric.has(i) ? ' class="cl-num"' : ''}>${inline(cell)}</td>`;
            })
            .join('');
          return `<tr>${cells}</tr>`;
        })
        .join('\n            ');
      return `<figure class="cl-table-fig">
        <div class="cl-table-card">
          <div class="cl-table-wrap">
            <table class="cl-table">
              <thead><tr>${head}</tr></thead>
              <tbody>
            ${body}
              </tbody>
            </table>
          </div>
        </div>
        ${block.caption ? `<figcaption class="cl-table-cap">${esc(block.caption)}</figcaption>` : ''}
      </figure>`;
    }
    case 'callout':
      return `<aside class="cl-callout">
        <p class="cl-callout-title">${esc(block.title)}</p>
        <p class="cl-callout-body">${inline(block.text)}</p>
      </aside>`;
    case 'links':
      return `<p class="cl-group-links">${block.items
        .map((l) => `<a class="cl-link" href="${esc(l.href)}">${esc(l.label)}</a>`)
        .join(' · ')}</p>`;
  }
}

function renderSection(sec: PostSection): string {
  return `<section class="cl-post-sec" id="${esc(sec.id)}" aria-labelledby="sec-${esc(sec.id)}">
    <h2 id="sec-${esc(sec.id)}">${esc(sec.heading)}</h2>
    ${sec.blocks.map(renderBlock).join('\n    ')}
  </section>`;
}

function shell(opts: {
  title: string;
  ogTitle?: string;
  ogType?: 'website' | 'article';
  ogUrl: string;
  ogImage?: string;
  description: string;
  body: string;
}): string {
  const ogTitle = esc(opts.ogTitle ?? opts.title);
  const ogDesc = esc(opts.description);
  const ogImageTags = opts.ogImage
    ? `\n<meta property="og:image" content="${esc(opts.ogImage)}">\n<meta property="og:image:width" content="1200">\n<meta property="og:image:height" content="630">\n<meta name="twitter:card" content="summary_large_image">\n<meta name="twitter:title" content="${ogTitle}">\n<meta name="twitter:description" content="${ogDesc}">\n<meta name="twitter:image" content="${esc(opts.ogImage)}">`
    : `\n<meta property="og:image" content="${SITE}/semguard.png">\n<meta name="twitter:card" content="summary">\n<meta name="twitter:title" content="${ogTitle}">\n<meta name="twitter:description" content="${ogDesc}">`;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="theme-color" content="#fbf8f4" media="(prefers-color-scheme: light)">
<meta name="theme-color" content="#161211" media="(prefers-color-scheme: dark)">
<meta name="description" content="${ogDesc}">
<meta property="og:type" content="${opts.ogType ?? 'website'}">
<meta property="og:title" content="${ogTitle}">
<meta property="og:description" content="${ogDesc}">
<meta property="og:url" content="${esc(opts.ogUrl)}">${ogImageTags}
<link rel="icon" type="image/png" href="/favicon.png">
<link rel="stylesheet" href="/site.css">
<link rel="stylesheet" href="/changelog.css">
<script src="/site.js" defer></script>
<title>${esc(opts.title)}</title>
</head>
<body>
<header class="cl-topbar">
  <div class="cl-topbar-inner">
    <a class="cl-brand" href="/">
      <img src="/semguard.png" width="26" height="26" alt="">
      <span>semguard</span>
    </a>
    <nav class="cl-nav" aria-label="Site navigation">
      <a href="/try">try</a>
      <a href="/changelog" aria-current="page">changelog</a>
      <a href="/llms.txt">llms.txt</a>
      <a href="${REPO}" aria-label="semguard on GitHub">${GITHUB_SVG}</a>
    </nav>
  </div>
</header>
<main class="cl-page">
${opts.body}
</main>
<footer class="cl-footer">made with &lt;3 by <a href="https://x.com/leostera">@leostera</a> at <a href="https://cloudflare.com">@cloudflare</a></footer>
</body>
</html>`;
}

export function changelogIndex(posts: readonly ReleasePost[]): string {
  const rows = posts
    .map(
      (p) => `<article class="cl-index-row" id="${esc(p.slug)}" aria-labelledby="idx-${esc(p.slug)}">
        <p class="cl-byline"><time datetime="${esc(p.date)}">${esc(p.dateLabel)}</time> <span aria-hidden="true">·</span> <span class="cl-ver">${esc(p.tag)}</span></p>
        <h2 id="idx-${esc(p.slug)}"><a href="/changelog/${esc(p.slug)}">${esc(p.title)}</a></h2>
        <p class="cl-summary">${esc(p.summary)}</p>
      </article>`,
    )
    .join('\n\n');

  return shell({
    title: 'Changelog — semguard',
    ogTitle: 'semguard changelog',
    ogUrl: `${SITE}/changelog`,
    description: 'Release announcements and measurements for semguard.',
    body: `<header class="cl-hero">
  <h1 id="changelog-title">Changelog</h1>
  <p class="cl-lede">Release announcements for semguard. Full commit history and binary archives live on <a class="cl-link" href="${REPO}/releases">GitHub Releases</a>.</p>
</header>
<section class="cl-index-list" aria-label="Release posts">
${rows}
</section>`,
  });
}

export function changelogPost(
  post: ReleasePost,
  older: ReleasePost | undefined,
  newer: ReleasePost | undefined,
): string {
  const introHtml = post.intro.map((p) => `<p class="cl-p">${inline(p)}</p>`).join('\n  ');

  const installHtml = post.installCmd
    ? `<div class="cl-upgrade">
    <code>$ ${esc(post.installCmd)}</code>
    <div class="cl-copy-wrap">
      <button type="button" class="cl-copy-btn" data-copy="${esc(post.installCmd)}" data-toast="Copied install command">copy</button>
      <span class="copy-toast" role="status" hidden></span>
    </div>
  </div>`
    : '';

  const releaseNotesLine = post.prevTag
    ? `<p class="cl-p">You can also read the full commit list in the <a class="cl-link" href="${REPO}/compare/${esc(post.prevTag)}...${esc(post.tag)}">${esc(post.tag)} diff</a> or download prebuilt binaries from the <a class="cl-link" href="${REPO}/releases/tag/${esc(post.tag)}">GitHub release</a>.</p>`
    : `<p class="cl-p">Prebuilt binaries and checksums are available on the <a class="cl-link" href="${REPO}/releases/tag/${esc(post.tag)}">GitHub release</a>.</p>`;

  const toc =
    post.sections.length > 1
      ? `<nav class="cl-toc" aria-labelledby="toc-heading">
    <h2 id="toc-heading">What’s in ${esc(post.version)}</h2>
    <ul>
      ${post.sections.map((s) => `<li><a class="cl-link" href="#${esc(s.id)}">${esc(s.heading)}</a></li>`).join('\n      ')}
    </ul>
  </nav>`
      : '';

  const pager =
    newer || older
      ? `<nav class="cl-pager" aria-label="Adjacent releases">
    <div>${newer ? `<span class="cl-pager-dir">Newer</span><a class="cl-link" href="/changelog/${esc(newer.slug)}">${esc(newer.tag)}: ${esc(newer.title)}</a>` : ''}</div>
    <div class="cl-pager-right">${older ? `<span class="cl-pager-dir">Older</span><a class="cl-link" href="/changelog/${esc(older.slug)}">${esc(older.tag)}: ${esc(older.title)}</a>` : ''}</div>
  </nav>`
      : '';

  return shell({
    title: `${post.title} — semguard`,
    ogTitle: `semguard ${post.version}: ${post.title}`,
    ogType: 'article',
    ogUrl: `${SITE}/changelog/${post.slug}`,
    ogImage: post.ogImage,
    description: post.summary,
    body: `<article class="cl-post" aria-labelledby="post-title">
  <header class="cl-hero cl-hero-plain">
    <p class="cl-breadcrumb"><a class="cl-link" href="/changelog">← All releases</a></p>
    <h1 id="post-title">${esc(post.title)}</h1>
    <p class="cl-byline"><time datetime="${esc(post.date)}">${esc(post.dateLabel)}</time> <span aria-hidden="true">·</span> <span class="cl-ver">semguard ${esc(post.version)}</span></p>
  </header>

  <div class="cl-post-content">
    ${introHtml}
    ${installHtml}
    ${releaseNotesLine}
    ${toc}
    <div class="cl-post-body">
      ${post.sections.map(renderSection).join('\n\n      ')}
    </div>
    ${pager}
  </div>
</article>`,
  });
}

export function changelogNotFound(pathname: string): string {
  return shell({
    title: 'Release not found — semguard',
    ogUrl: `${SITE}${pathname}`,
    description: 'That semguard release post does not exist.',
    body: `<header class="cl-hero cl-hero-plain">
  <h1 id="not-found-title">Release not found</h1>
  <p class="cl-lede">There is no release post at <code>${esc(pathname)}</code>. Browse published releases on the <a class="cl-link" href="/changelog">changelog</a>.</p>
</header>`,
  });
}
