package sh.nia.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sh.nia.android.core.AppModel

/**
 * Pairing, the way in for a phone that has no account
 * (`docs/plans/2026-12-02-device-pairing.md`).
 *
 * Two ways, either way round: show this device's eighteen-digit **match
 * code**, or type another device's. There is nobody to approve — the code is
 * the permission. Whoever types the right code is let into the group, and the
 * group's key is agreed between the two devices (X25519), so the relay never
 * holds it.
 *
 * Eighteen digits, not six: the relay keeps only a PBKDF2 verifier, but six
 * digits are a million guesses, and whoever holds the relay's database could
 * enumerate them and join with a code they never saw. Six-digit codes minted
 * by a build before the change are still taken here until they expire.
 */
@Composable
fun PairingScreen(model: AppModel, onPaired: () -> Unit) {
    val scope = rememberCoroutineScope()
    var code by remember { mutableStateOf<String?>(null) }
    var typed by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }

    // The other device may take its time: the group key arrives from the
    // relay, and the screen watches for it.
    LaunchedEffect(Unit) {
        while (true) {
            delay(2_000)
            val device = model.collectPairing() ?: continue
            if (device.paired) {
                model.startPaired()
                onPaired()
                return@LaunchedEffect
            }
        }
    }

    Column(
        Modifier.fillMaxSize().safeDrawingPadding().padding(horizontal = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Text("Pair this device", style = MaterialTheme.typography.headlineMedium)
        Spacer(Modifier.height(10.dp))
        Text(
            "Pair with a device you already use. Your chats and agents then stay in step across your devices.",
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(36.dp))
        code?.let {
            Text(
                it.chunked(6).joinToString(" "),
                fontSize = 24.sp,
                fontWeight = FontWeight.Medium,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurface,
                textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(10.dp))
            Text(
                "Type this code on the other device. It works once, for ten minutes.",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(24.dp))
        }
        OutlinedTextField(
            value = typed,
            onValueChange = { typed = it.filter(Char::isDigit).take(18) },
            label = { Text("The other device's match code") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
            modifier = Modifier.fillMaxWidth(),
        )
        Spacer(Modifier.height(16.dp))
        Button(
            onClick = {
                if (busy) return@Button
                busy = true
                error = null
                scope.launch {
                    try {
                        model.joinPairingCode(typed)
                        typed = ""
                    } catch (e: Exception) {
                        error = e.message ?: "Pairing didn't work. Try again."
                    } finally {
                        busy = false
                    }
                }
            },
            // (Eighteen digits, or the six of a code minted before the change.)
            enabled = (typed.length == 18 || typed.length == 6) && !busy,
            modifier = Modifier.fillMaxWidth().heightIn(min = ButtonDefaults.MediumContainerHeight),
            shapes = ButtonDefaults.shapes(),
            contentPadding = ButtonDefaults.contentPaddingFor(ButtonDefaults.MediumContainerHeight),
        ) {
            Text("Pair", style = ButtonDefaults.textStyleFor(ButtonDefaults.MediumContainerHeight))
        }
        Spacer(Modifier.height(12.dp))
        OutlinedButton(
            onClick = {
                if (busy) return@OutlinedButton
                busy = true
                error = null
                scope.launch {
                    try {
                        code = model.newPairingCode().code
                    } catch (e: Exception) {
                        error = e.message ?: "Couldn't make a match code. Try again."
                    } finally {
                        busy = false
                    }
                }
            },
            enabled = !busy,
            modifier = Modifier.fillMaxWidth().heightIn(min = ButtonDefaults.MediumContainerHeight),
            shapes = ButtonDefaults.shapes(),
        ) {
            Text(
                if (code == null) "Show a match code" else "Make another code",
                style = ButtonDefaults.textStyleFor(ButtonDefaults.MediumContainerHeight),
            )
        }
        error?.let {
            Spacer(Modifier.height(20.dp))
            Text(
                it,
                color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodyMedium,
                textAlign = TextAlign.Center,
            )
        }
    }
}
