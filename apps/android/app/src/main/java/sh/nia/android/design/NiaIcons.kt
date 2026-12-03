package sh.nia.android.design

import androidx.annotation.DrawableRes
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import sh.nia.android.R

/**
 * Nia's icon set — the same glyphs the desktop (assets/icons,
 * Solar Linear + Nia's hand-drawn additions) and iOS draw, compiled to
 * VectorDrawables at build time by scripts/android/svg2vd.py.
 */
object NIcons {
    val NewSession = R.drawable.ni_pen_new_square
    val Search = R.drawable.ni_magnifer
    val TabSessions = R.drawable.ni_tab_chat
    val TabSettings = R.drawable.ni_tab_settings
    val Back = R.drawable.ni_arrow_left
    val More = R.drawable.ni_more_horizontal
    val Close = R.drawable.ni_close
    val Plus = R.drawable.ni_plus
    val Attach = R.drawable.ni_paperclip
    val Send = R.drawable.ni_arrow_up
    val Stop = R.drawable.ni_stop
    val Check = R.drawable.ni_check
    val ChevronDown = R.drawable.ni_alt_arrow_down
    val ChevronUp = R.drawable.ni_alt_arrow_up
    val ChevronRight = R.drawable.ni_alt_arrow_right
    val ArrowDown = R.drawable.ni_arrow_down
    val Branch = R.drawable.ni_git_branch
    val PullRequest = R.drawable.ni_pull_request
    val Effort = R.drawable.ni_tuning
    val Queue = R.drawable.ni_clock_circle
    val Context = R.drawable.ni_widget
    val Warning = R.drawable.ni_danger_triangle
    val Pin = R.drawable.ni_pin
    val Archive = R.drawable.ni_archive_minimalistic
    val Unarchive = R.drawable.ni_archive_up_minimalistic
    val Rename = R.drawable.ni_pen
    val Copy = R.drawable.ni_copy
    val Delete = R.drawable.ni_trash_bin_minimalistic
    val Home = R.drawable.ni_home
    val Folder = R.drawable.ni_folder
    val Project = R.drawable.ni_folder_with_files
    val Laptop = R.drawable.ni_laptop
    val Monitor = R.drawable.ni_monitor
    val Phone = R.drawable.ni_smartphone
    val Server = R.drawable.ni_remote_server
    val Sun = R.drawable.ni_sun
    val Moon = R.drawable.ni_moon
    val Magic = R.drawable.ni_magic_stick_3
    val Info = R.drawable.ni_info_circle
    /** The desktop's status glyphs: an approval asked (a shield with a question), a question asked. */
    val StatusApproval = R.drawable.ni_status_approval
    val StatusInput = R.drawable.ni_status_input
    val Logout = R.drawable.ni_logout_2
    val Offline = R.drawable.ni_wifi_off
    val Chat = R.drawable.ni_chat_round_line
    val Refresh = R.drawable.ni_refresh
    val Text = R.drawable.ni_document
    val Image = R.drawable.ni_file_image
    val Link = R.drawable.ni_arrow_up_right
    val Share = R.drawable.ni_share
    val Camera = R.drawable.ni_camera
    val Gallery = R.drawable.ni_gallery
    val File = R.drawable.ni_document_add
    val Bell = R.drawable.ni_bell
    val Mic = R.drawable.ni_microphone
    val MicOff = R.drawable.ni_microphone_off
    val HangUp = R.drawable.ni_phone_hang_up
    val Speaker = R.drawable.ni_volume_loud
    val Collapse = R.drawable.ni_collapse_arrows
    val Sort = R.drawable.ni_sort_vertical
    val FolderTree = R.drawable.ni_folder_tree
    val Worktree = R.drawable.ni_worktree
    val Restart = R.drawable.ni_restart
    val Command = R.drawable.ni_command
    val Settings = R.drawable.ni_settings
    val Terminal = R.drawable.ni_terminal
    val Fork = R.drawable.ni_fork
    val Bot = R.drawable.ni_bot
    val SideChats = R.drawable.ni_chats
    val Companions = R.drawable.ni_layers
    val Keyboard = R.drawable.ni_keyboard
    val KeyboardHide = R.drawable.ni_keyboard_hide
    val Paste = R.drawable.ni_clipboard
    val ArrowUp = R.drawable.ni_alt_arrow_up
    val ArrowLeft = R.drawable.ni_alt_arrow_left
    val ArrowRight = R.drawable.ni_alt_arrow_right
    val Minus = R.drawable.ni_minus
    val Cloud = R.drawable.ni_cloud
    val Wallet = R.drawable.ni_wallet
    val Key = R.drawable.ni_key_minimalistic
    val Globe = R.drawable.ni_global
    val GitHub = R.drawable.ni_github
    val Nia = R.drawable.ni_nia
    val Menu = R.drawable.ni_menu
}

@Composable
fun NIcon(
    @DrawableRes icon: Int,
    contentDescription: String?,
    modifier: Modifier = Modifier,
    tint: Color = LocalContentColor.current,
) {
    Icon(painterResource(icon), contentDescription, modifier, tint)
}
