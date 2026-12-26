/**
 * Every age rating a host knows, by board, mildest first. A rating's name is its id and its
 * label in every language. clients/shared/age-rating-vectors.json pins the list.
 */
export const AGE_BOARDS: Readonly<Record<string, readonly string[]>> = {
	PEGI: ["PEGI 3", "PEGI 7", "PEGI 12", "PEGI 16", "PEGI 18"],
	ESRB: ["ESRB E", "ESRB E10+", "ESRB T", "ESRB M", "ESRB AO"],
	USK: ["USK 0", "USK 6", "USK 12", "USK 16", "USK 18"],
};
