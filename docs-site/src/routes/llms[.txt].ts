import { createFileRoute } from '@tanstack/react-router'
import { llms } from 'fumadocs-core/source'
import { SITE_URL } from '@/lib/site'
import { source } from '@/lib/source'

// https://llmstxt.org: every page with its description, for AI assistants.
export const Route = createFileRoute('/llms.txt')({
  server: {
    handlers: {
      GET: async () =>
        new Response(
          await llms(source, { renderUrl: (item) => SITE_URL + item.url }).index(),
          { headers: { 'Content-Type': 'text/plain; charset=utf-8' } },
        ),
    },
  },
})
