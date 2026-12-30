import { createFileRoute, notFound, redirect } from '@tanstack/react-router'
import { DocsLayout } from 'fumadocs-ui/layouts/docs'
import { createServerFn } from '@tanstack/react-start'
import { SITE_URL } from '@/lib/site'
import { source } from '@/lib/source'
import browserCollections from 'collections/browser'
import { DocsBody, DocsDescription, DocsPage, DocsTitle } from 'fumadocs-ui/layouts/docs/page'
import { baseOptions } from '@/lib/layout.shared'
import { useFumadocsLoader } from 'fumadocs-core/source/client'
import { Suspense } from 'react'
import { useMDXComponents } from '@/components/mdx'

/** Pages that moved, old slug → new, so an old link or bookmark still lands. */
const moved: Record<string, string> = {
  'profiles-and-links': 'presets-and-links',
  status: 'support-matrix',
  'build-from-source': 'developers/build-from-source',
  'multi-seat-contract': 'developers/multi-seat-contract',
}

export const Route = createFileRoute('/docs/$')({
  component: Page,
  loader: async ({ params }) => {
    const to = moved[params._splat ?? '']
    if (to) throw redirect({ to: '/docs/$', params: { _splat: to }, statusCode: 301 })
    const slugs = params._splat?.split('/') ?? []
    const data = await serverLoader({ data: slugs })
    await clientLoader.preload(data.path)
    return data
  },
  head: ({ loaderData: page }) =>
    page
      ? {
          meta: [
            { title: `${page.title} – Punktfunk Docs` },
            { name: 'description', content: page.description },
            { property: 'og:title', content: page.title },
            { property: 'og:description', content: page.description },
            { property: 'og:url', content: SITE_URL + page.url },
          ],
          links: [{ rel: 'canonical', href: SITE_URL + page.url }],
        }
      : {},
})

const serverLoader = createServerFn({
  method: 'GET',
})
  .validator((slugs: string[]) => slugs)
  .handler(async ({ data: slugs }) => {
    const page = source.getPage(slugs)
    if (!page) throw notFound()

    return {
      path: page.path,
      url: page.url,
      title: page.data.title,
      description: page.data.description,
      pageTree: await source.serializePageTree(source.getPageTree()),
    }
  })

const clientLoader = browserCollections.docs.createClientLoader({
  component({ toc, frontmatter, default: MDX }, _props: undefined) {
    return (
      <DocsPage toc={toc}>
        <DocsTitle>{frontmatter.title}</DocsTitle>
        <DocsDescription>{frontmatter.description}</DocsDescription>
        <DocsBody>
          <MDX components={useMDXComponents()} />
        </DocsBody>
      </DocsPage>
    )
  },
})

function Page() {
  const data = useFumadocsLoader(Route.useLoaderData())

  return (
    <DocsLayout {...baseOptions()} tree={data.pageTree}>
      <Suspense>{clientLoader.useContent(data.path)}</Suspense>
    </DocsLayout>
  )
}
