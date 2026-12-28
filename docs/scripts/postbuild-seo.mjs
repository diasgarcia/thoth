import { copyFile, readdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

const SITE_URL = 'https://thoth.diasgarcia.com';
const themeDir = path.resolve(process.cwd(), 'docs', 'theme');
const bookDir = path.resolve(process.cwd(), 'docs', 'book');
const today = new Date().toISOString().slice(0, 10);
const EXTRA_ICONS = ['favicon.ico', 'favicon-48x48.png', 'favicon-96x96.png', 'apple-touch-icon.png'];

async function collectHtmlFiles(dir, baseDir = dir) {
  const entries = await readdir(dir, { withFileTypes: true });
  const files = [];

  for (const entry of entries) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...(await collectHtmlFiles(fullPath, baseDir)));
    } else if (entry.isFile() && entry.name.endsWith('.html')) {
      files.push(path.relative(baseDir, fullPath).split(path.sep).join('/'));
    }
  }

  return files.sort();
}

function pageUrlFromRel(relPath) {
  if (relPath === 'index.html') {
    return `${SITE_URL}/`;
  }
  if (relPath.endsWith('/index.html')) {
    return `${SITE_URL}/${relPath.slice(0, -'index.html'.length)}`;
  }
  if (relPath.endsWith('.html')) {
    return `${SITE_URL}/${relPath.slice(0, -'.html'.length)}`;
  }
  return `${SITE_URL}/${relPath}`;
}

async function injectCanonicalAndOgUrl(relPath) {
  const filePath = path.join(bookDir, relPath);
  const html = await readFile(filePath, 'utf8');
  const isNoIndex = relPath === '404.html' || relPath === 'print.html' || relPath === 'toc.html';
  const url = pageUrlFromRel(relPath);

  let updated = html;
  if (isNoIndex) {
    updated = updated.replace(
      /<meta name="robots" content="[^"]*">/,
      '<meta name="robots" content="noindex, follow">'
    );
  } else if (!updated.includes('rel="canonical"')) {
    updated = updated.replace(
      '</head>',
      `  <link rel="canonical" href="${url}">\n  <meta property="og:url" content="${url}">\n</head>`
    );
  }

  if (updated !== html) {
    await writeFile(filePath, updated, 'utf8');
  }
}

async function main() {
  const htmlFiles = await collectHtmlFiles(bookDir);
  const indexable = htmlFiles.filter(
    (f) => f !== '404.html' && f !== 'print.html' && f !== 'toc.html'
  );

  for (const relPath of htmlFiles) {
    await injectCanonicalAndOgUrl(relPath);
  }

  const sitemapUrls = indexable
    .map((rel) => {
      const loc = pageUrlFromRel(rel);
      const priority = rel === 'index.html' ? '1.0' : '0.8';
      return `  <url>\n    <loc>${loc}</loc>\n    <lastmod>${today}</lastmod>\n    <priority>${priority}</priority>\n  </url>`;
    })
    .join('\n');

  const sitemapXml = [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">',
    sitemapUrls,
    '</urlset>',
    '',
  ].join('\n');

  const robotsTxt = `User-agent: *\nAllow: /\n\nSitemap: ${SITE_URL}/sitemap.xml\n`;

  const headers = [
    '/*',
    '  X-Content-Type-Options: nosniff',
    '  X-Frame-Options: DENY',
    '  Referrer-Policy: strict-origin-when-cross-origin',
    '  Permissions-Policy: camera=(), microphone=(), geolocation=()',
    '  Strict-Transport-Security: max-age=31536000; includeSubDomains',
    "  Content-Security-Policy: default-src 'self'; script-src 'self' 'unsafe-inline' https://static.cloudflareinsights.com; style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data:; connect-src 'self' https://cloudflareinsights.com; base-uri 'self'; frame-ancestors 'none'; object-src 'none'",
    '',
    '/images/*',
    '  Cache-Control: public, max-age=2592000',
    '',
    '/fonts/*',
    '  Cache-Control: public, max-age=31536000, immutable',
    '',
  ].join('\n');

  await Promise.all([
    writeFile(path.join(bookDir, 'sitemap.xml'), sitemapXml, 'utf8'),
    writeFile(path.join(bookDir, 'robots.txt'), robotsTxt, 'utf8'),
    writeFile(path.join(bookDir, '_headers'), headers, 'utf8'),
    ...EXTRA_ICONS.map((icon) => copyFile(path.join(themeDir, icon), path.join(bookDir, icon))),
  ]);

  console.log(`thoth SEO gerado: ${indexable.length} páginas, sitemap.xml, robots.txt e _headers.`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
