const p = (n: number, w = 2): string => String(n).padStart(w, "0");

/** `punktfunk-logs-20260730-142231.log`: sorts by time in a downloads folder. */
export const stampedName = (what: string, ext: string, at: Date): string =>
	`punktfunk-${what}-${p(at.getFullYear(), 4)}${p(at.getMonth() + 1)}${p(at.getDate())}-${p(at.getHours())}${p(at.getMinutes())}${p(at.getSeconds())}.${ext}`;

export const downloadBlob = (blob: Blob, filename: string): void => {
	const url = URL.createObjectURL(blob);
	const a = document.createElement("a");
	a.href = url;
	a.download = filename;
	document.body.appendChild(a);
	a.click();
	a.remove();
	URL.revokeObjectURL(url);
};
