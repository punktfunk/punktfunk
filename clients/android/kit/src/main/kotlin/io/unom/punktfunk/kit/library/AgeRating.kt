package io.unom.punktfunk.kit.library

import org.json.JSONArray

/**
 * Age ratings of games and the one rule for "rated up to", the twin of
 * `punktfunk_core::age_rating`. Each board's ratings run mildest first, with the [age] one stands
 * for; [label] is the rating's own name, the same in every language.
 * `clients/shared/age-rating-vectors.json` pins the table and the rule.
 */
enum class AgeRating(val label: String, val age: Int) {
    PEGI_3("PEGI 3", 3),
    PEGI_7("PEGI 7", 7),
    PEGI_12("PEGI 12", 12),
    PEGI_16("PEGI 16", 16),
    PEGI_18("PEGI 18", 18),
    ESRB_E("ESRB E", 3),
    ESRB_E10("ESRB E10+", 10),
    ESRB_T("ESRB T", 13),
    ESRB_M("ESRB M", 17),
    ESRB_AO("ESRB AO", 18),
    USK_0("USK 0", 3),
    USK_6("USK 6", 6),
    USK_12("USK 12", 12),
    USK_16("USK 16", 16),
    USK_18("USK 18", 18);

    private val board: String get() = label.substringBefore(' ')

    /**
     * Whether a game rated [ratings] is within this limit. The limit's own board decides where it
     * rated the game, else the strictest age any other board gave. Null: no rating.
     */
    fun admits(ratings: List<AgeRating>): Boolean? =
        ratings.filter { it.board == board }.ifEmpty { ratings }.maxOfOrNull { it.age }?.let { it <= age }

    companion object {
        /** The rating called [name], in any case. Null for one this build doesn't know. */
        fun parse(name: String): AgeRating? =
            entries.firstOrNull { it.label.equals(name.trim(), ignoreCase = true) }

        /** An entry's `age_ratings`, sorted, each once. A name this build doesn't know is left out. */
        fun from(names: JSONArray?): List<AgeRating> =
            (0 until (names?.length() ?: 0)).mapNotNull { parse(names!!.optString(it)) }.distinct().sorted()

        /** [ratings] as [from] reads them. */
        fun toJson(ratings: List<AgeRating>): JSONArray = JSONArray(ratings.map { it.label })

        /**
         * The limits worth offering for games rated [present]: each board among them, without its
         * strictest rating, which would leave nothing out.
         */
        fun limits(present: List<AgeRating>): List<AgeRating> {
            val boards = present.mapTo(HashSet()) { it.board }
            return entries.filter { it.age < 18 && it.board in boards }
        }
    }
}
