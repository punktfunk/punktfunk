import { createFileRoute } from '@tanstack/react-router'
import { SITE_URL } from '@/lib/site'
import { source } from '@/lib/source'

export const Route = createFileRoute('/sitemap.xml')({
  server: {
    handlers: {
      GET: () => {
        const paths = ['/', '/api', ...source.getPages().map((page) => page.url)]
        const urls = paths.map((path) => `<url><loc>${SITE_URL}${path}</loc></url>`).join('\n')
        return new Response(
          `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`,
          { headers: { 'Content-Type': 'application/xml; charset=utf-8' } },
        )
      },
    },
  },
})
