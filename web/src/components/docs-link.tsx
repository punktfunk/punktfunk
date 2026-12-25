// The console does not host manuals (design/web-console-overhaul.md §2.2): a hint states the
// consequence in one sentence, and everything longer lives in docs-site behind this link.
import { ArrowUpRight } from "lucide-react";
import type { FC, ReactNode } from "react";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";

const DOCS_BASE = "https://docs.punktfunk.unom.io/docs";

/** `path` is a docs-site route, optionally with an anchor: `virtual-displays#keep-alive`. */
export const DocsLink: FC<{
	path: string;
	className?: string;
	children?: ReactNode;
}> = ({ path, className, children }) => (
	<ExternalLink href={`${DOCS_BASE}/${path}`} className={className}>
		{children ?? m.docs_link()}
	</ExternalLink>
);

/** A page outside the console, in a new tab. */
export const ExternalLink: FC<{
	href: string;
	className?: string;
	children: ReactNode;
}> = ({ href, className, children }) => (
	<a
		href={href}
		target="_blank"
		rel="noreferrer"
		className={cn(
			"inline-flex items-center gap-0.5 underline underline-offset-4 transition-colors hover:text-foreground",
			className,
		)}
	>
		{children}
		<ArrowUpRight className="size-3 shrink-0" aria-hidden />
	</a>
);
