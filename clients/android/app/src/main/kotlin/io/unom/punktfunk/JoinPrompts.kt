package io.unom.punktfunk

import android.content.Intent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.security.isPunktfunkInviteServer

private const val PRIVACY_POLICY_URL = "https://punktfunk.unom.io/legal/privacy"

/** What [flow] shows, over either shell. */
@Composable
fun JoinPrompts(flow: JoinFlow) {
    when (val stage = flow.stage) {
        null -> {}
        is JoinFlow.Stage.Asking -> JoinPrompt(stage.ask, onJoin = flow::join, onDismiss = flow::cancel)
        is JoinFlow.Stage.Connecting ->
            ConnectModal(ConnectPhase.Connecting(stage.ask.name), onCancel = flow::cancel, onRetry = {})
        is JoinFlow.Stage.Waiting -> JoinWaitPrompt(stage.code, onCancel = flow::cancel)
        is JoinFlow.Stage.NotIn -> NotJoinedPrompt(stage, onRetry = flow::join, onDismiss = flow::cancel)
    }
}

/**
 * What joining means, before anything is sent. The host's name and the server come from the link,
 * so both are plain text, and the policy is offered only for the server it covers.
 */
@Composable
private fun JoinPrompt(ask: JoinAsk, onJoin: () -> Unit, onDismiss: () -> Unit) {
    val server = ask.invite?.server.orEmpty()
    val ours = isPunktfunkInviteServer(server)
    PunktfunkDialog(
        title = stringResource(R.string.join_title, ask.name),
        onDismiss = onDismiss,
        actions = listOf(
            DialogAction(stringResource(R.string.join_action), primary = true, onClick = onJoin),
            DialogAction(stringResource(R.string.common_cancel), onClick = onDismiss),
        ),
        dismissOnOutsideTap = false,
    ) {
        PromptText(stringResource(R.string.join_approval_hint))
        PromptText(
            if (ours) {
                stringResource(R.string.join_server_punktfunk_hint)
            } else {
                stringResource(R.string.join_server_other_hint, server)
            },
        )
        if (ours) {
            val browser = LocalUriHandler.current
            // A TV without a browser has nothing to open the page with.
            TextButton(onClick = { runCatching { browser.openUri(PRIVACY_POLICY_URL) } }) {
                Text(stringResource(R.string.join_privacy_policy))
            }
        }
    }
}

/**
 * The host's operator decides: the code they compare, large enough to read out over a call, and
 * sent as text through the system's share sheet.
 */
@Composable
private fun JoinWaitPrompt(code: String?, onCancel: () -> Unit) {
    val context = LocalContext.current
    val share = stringResource(R.string.join_share_code)
    val cancel = stringResource(R.string.common_cancel)
    PunktfunkDialog(
        title = stringResource(R.string.pair_waiting_for_approval),
        onDismiss = onCancel,
        actions = buildList {
            if (code != null) {
                add(
                    DialogAction(share, primary = true) {
                        val text = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, code)
                        // A TV may have nothing that shows a share sheet.
                        runCatching { context.startActivity(Intent.createChooser(text, null)) }
                    },
                )
            }
            add(DialogAction(cancel, primary = code == null, onClick = onCancel))
        },
        dismissOnOutsideTap = false,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
            PromptText(stringResource(R.string.join_send_code_hint))
        }
        PromptText(stringResource(R.string.join_starts_itself))
        if (code != null) {
            val said = stringResource(R.string.pair_device_code, code)
            SelectionContainer {
                Text(
                    code,
                    Modifier.semantics { contentDescription = said },
                    style = MaterialTheme.typography.headlineSmall,
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.Medium,
                    color = MaterialTheme.colorScheme.onSurface,
                )
            }
        }
    }
}

/** Why the join didn't get in, with a retry only where another one can end differently. */
@Composable
private fun NotJoinedPrompt(stage: JoinFlow.Stage.NotIn, onRetry: () -> Unit, onDismiss: () -> Unit) {
    val again = ConnectErrors.joinsAgain(stage.token)
    PunktfunkDialog(
        title = stringResource(R.string.join_failed_title, stage.ask.name),
        onDismiss = onDismiss,
        actions = buildList {
            if (again) add(DialogAction(stringResource(R.string.common_retry), primary = true, onClick = onRetry))
            add(DialogAction(stringResource(R.string.common_close), primary = !again, onClick = onDismiss))
        },
        dismissOnOutsideTap = false,
    ) {
        PromptText(stage.said.ifEmpty { stringResource(ConnectErrors.joinMessage(stage.token)) })
    }
}
