import type { FC } from "react";
import { DocsLink } from "@/components/docs-link";
import Logo from "@/components/logo";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";

/** Why the last attempt did not sign in. Only `wrong` means the password was read and refused:
 * the throttle answers before reading it, and a console with no password set refuses everyone. */
export type LoginError =
	| { kind: "wrong" }
	| { kind: "throttled"; seconds: number }
	| { kind: "unconfigured" }
	| { kind: "failed" };

export const LoginView: FC<{
	action: (data: FormData) => void;
	error: LoginError | null;
	busy: boolean;
}> = ({ action, error, busy }) => {
	const locale = useLocale();
	return (
		// CSS, not motion: the form works before hydration, so it must be visible before JS runs.
		<div className="flex flex-col min-h-screen items-center justify-center p-6">
			<div className="mb-8 flex w-[120px] animate-in fade-in zoom-in-50 slide-in-from-bottom-12 fill-mode-both duration-900 ease-(--ease-out-quint)">
				<Logo />
			</div>
			<Card className="w-full max-w-sm h-fit grow-0 animate-in fade-in zoom-in-90 fill-mode-both delay-150 duration-700 ease-(--ease-out-quint)">
				<CardHeader className="items-start text-left">
					<CardTitle className="text-xl">{m.login_title()}</CardTitle>
					<p className="text-sm text-muted-foreground">
						{m.login_subtitle()}{" "}
						<DocsLink path="forgot-password">{m.login_docs_link()}</DocsLink>
					</p>
				</CardHeader>
				<CardContent>
					{/* The button never gates on field content: what is in the field reaches the
					    action as FormData, and `required` alone refuses an empty submit. */}
					<form action={action} className="space-y-4">
						<div className="space-y-2">
							<Label htmlFor="pw">{m.login_password()}</Label>
							<Input
								id="pw"
								name="password"
								type="password"
								autoFocus
								required
								autoComplete="current-password"
							/>
						</div>
						{error && !busy && (
							<p className="text-sm text-destructive" role="alert">
								{error.kind === "throttled"
									? m.login_throttled({
											when: retryWhen(error.seconds, locale),
										})
									: error.kind === "unconfigured"
										? m.login_not_configured()
										: error.kind === "failed"
											? m.login_failed()
											: m.login_error()}
							</p>
						)}
						<Button type="submit" className="w-full" disabled={busy}>
							{busy ? m.login_signing_in() : m.login_submit()}
						</Button>
					</form>
				</CardContent>
			</Card>
		</div>
	);
};

/** "in 30 seconds" / "in 5 Minuten" — the platform owns the wording, so a wait costs no strings
 * of ours in either locale. Minutes past a minute: nobody counts down 273 seconds. */
function retryWhen(seconds: number, locale: string): string {
	const fmt = new Intl.RelativeTimeFormat(locale, { numeric: "always" });
	return seconds < 60
		? fmt.format(seconds, "second")
		: fmt.format(Math.ceil(seconds / 60), "minute");
}
