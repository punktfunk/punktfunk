package io.unom.punktfunk

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** `sdk = [36]`: Robolectric's newest android-all. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class KeyRowEditorTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun theSwitchHidesTheRowAndKeepsItsButtons() {
        val row = listOf(RowSlot.Key("tab"))
        var cfg by mutableStateOf(OverlayConfig(List(6) { null }, row = row))
        compose.setContent { KeyRowEditor(cfg, onChange = { cfg = it }, onBack = {}) }
        compose.onNodeWithText("Tab").assertExists()

        compose.onNode(isToggleable()).performClick()
        compose.onNodeWithText("Tab").assertDoesNotExist()
        assertEquals(true to row, cfg.rowHidden to cfg.row)

        compose.onNode(isToggleable()).performClick()
        compose.onNodeWithText("Tab").assertExists()
        assertEquals(false to row, cfg.rowHidden to cfg.row)
    }
}
