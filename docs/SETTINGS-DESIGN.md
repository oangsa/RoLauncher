# Settings design

Show the choices people use most in the first pane. Put raw values, imports, backups, and rarely used controls in **Advanced** or collapsible sections. Keep search where it helps people find options.

## Copy and help

- Cut visible copy when simplifying dense settings screens. Use short, familiar labels and actions like **Apply**, **Save**, **Discard**, **Back up**, and **Restore**.
- Add inline copy only when the label leaves the effect unclear or safety-critical.
- Put optional detail in a trailing **ⓘ** using the shared `info_tip` control (`desktop/src/components/menu.rs`). Hover shows a tooltip; click or keyboard Enter/Space opens the same help popover. Keep help to one or two short sentences.
- Keep actionable errors, restart instructions, shared installation scope, external-modification conflicts, and effects that close processes or replace data visible at the relevant control or confirmation dialog.
- Use existing `AppTheme` and `DensityTokens` across light and dark themes; avoid hardcoded colors.

## Destinations

- **General**: Appearance and window close behavior. Secondary tray/exit detail sits in trailing help; the automatic-rejoin exit consequence stays visible.
- **Game joining**: Join type, server selector, and multi-instance controls use trailing help for secondary rules. Restart notices and background-cleanup process warnings stay visible.
- **Roblox**: Organizes settings into **Client**, **Graphics**, **Advanced FastFlags**, and **Customization**. **Client** manages installation mode, updates, repair, download cache, and optional protocol registration; **Graphics** opens on common presets and Sync; **Advanced FastFlags** exposes flag search, individual allowlisted flags, JSON editing, file import/export, and FastFlag backups; **Customization** shows cursors, fonts, emoji, and sounds first with **Packages & backups** separated under a toggle. Shared installation scope and restart notices remain visible.
- **Discord**: Webhook notifications and bot slash commands use concise labels and trailing help for Discord scopes, masked secrets, and allowed user IDs while keeping connection and delivery status visible.
- **Backups**: Encrypted backup creation and restoration put retention details in trailing help and keep the stop-accounts prerequisite visible.
- **Updates**: Official update checks and beta opt-in keep version, progress, and release-note controls visible and move scheduling and verification details into trailing help.
- **Resources**: Live/stale badge, charts, KPIs, and sortable process rows stay visible; sample age and managed-process scope sit in trailing help beside **Refresh**.
