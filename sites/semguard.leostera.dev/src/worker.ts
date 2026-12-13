/**
 * The semguard website at semguard.leostera.dev: the page, /install.md for agents, and the mark,
 * logos and styles from static assets.
 */
import { handleGitProxy, handleTarballProxy } from './git-proxy.ts';
import { agentIndex } from './agent-index.ts';
import { resolveChangelog } from './changelog/index.ts';
import { landing } from './landing.ts';
import { onboarding } from './onboarding.ts';
import { playground } from './playground.ts';

const HTML = {
  'content-type': 'text/html; charset=utf-8',
  'cache-control': 'public, max-age=300',
  'content-security-policy':
    "default-src 'none'; style-src 'self' 'unsafe-inline'; script-src 'self'; img-src 'self'; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
  'x-content-type-options': 'nosniff',
  'referrer-policy': 'strict-origin-when-cross-origin',
};

const PLAYGROUND_HTML = {
  'content-type': 'text/html; charset=utf-8',
  'cache-control': 'public, max-age=300',
  'content-security-policy':
    "default-src 'none'; style-src 'self' 'unsafe-inline'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src 'self' https://api.github.com https://raw.githubusercontent.com; img-src 'self'; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
  'x-content-type-options': 'nosniff',
  'referrer-policy': 'strict-origin-when-cross-origin',
};

const MARKDOWN = {
  'content-type': 'text/markdown; charset=utf-8',
  'cache-control': 'public, max-age=300',
  'x-content-type-options': 'nosniff',
};

/** The pages; null for what the static assets serve. */
export function handle(request: Request): Response | null {
  const url = new URL(request.url);
  const pages: Record<string, { body: () => string; headers: Record<string, string> }> = {
    '/': { body: landing, headers: HTML },
    '/try': { body: playground, headers: PLAYGROUND_HTML },
    '/try/': { body: playground, headers: PLAYGROUND_HTML },
    '/llms.txt': { body: agentIndex, headers: { ...MARKDOWN, 'content-type': 'text/plain; charset=utf-8' } },
    '/install.md': { body: () => onboarding, headers: MARKDOWN },
  };
  const page = pages[url.pathname];
  if (page) {
    if (request.method !== 'GET' && request.method !== 'HEAD')
      return new Response('Method not allowed', { status: 405, headers: { allow: 'GET, HEAD' } });
    return new Response(request.method === 'HEAD' ? null : page.body(), { headers: page.headers });
  }
  const changelog = resolveChangelog(url.pathname);
  if (!changelog) return null;
  if (request.method !== 'GET' && request.method !== 'HEAD')
    return new Response('Method not allowed', { status: 405, headers: { allow: 'GET, HEAD' } });
  if (changelog.redirect) {
    return new Response(null, {
      status: changelog.status,
      headers: { location: changelog.redirect, 'cache-control': 'public, max-age=300' },
    });
  }
  return new Response(request.method === 'HEAD' ? null : (changelog.html ?? ''), {
    status: changelog.status,
    headers: HTML,
  });
}

export default {
  async fetch(request, env): Promise<Response> {
    const { pathname } = new URL(request.url);
    if (pathname.startsWith('/api/tarball/')) {
      return handleTarballProxy(request);
    }
    if (pathname.startsWith('/api/git/')) {
      return handleGitProxy(request);
    }
    return handle(request) ?? env.ASSETS.fetch(request);
  },
} satisfies ExportedHandler<Env>;
