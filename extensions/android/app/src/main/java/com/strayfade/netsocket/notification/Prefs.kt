package com.strayfade.netsocket.notification

import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit
import java.util.UUID

class Prefs(context: Context) {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    var host: String
        get() = prefs.getString(KEY_HOST, DEFAULT_HOST)?.trim().orEmpty().ifEmpty { DEFAULT_HOST }
        set(value) = prefs.edit { putString(KEY_HOST, value.trim()) }

    var port: String
        get() = prefs.getString(KEY_PORT, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_PORT, value.trim()) }

    var useHttps: Boolean
        get() = prefs.getBoolean(KEY_USE_HTTPS, true)
        set(value) = prefs.edit { putBoolean(KEY_USE_HTTPS, value) }

    /** Secret for POST /v1/postNotification/:secret (notification forwarding). */
    var notificationSecret: String
        get() = prefs.getString(KEY_NOTIFICATION_SECRET, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_NOTIFICATION_SECRET, value.trim()) }

    /** Command Palette secret — optional legacy fallback for older servers. */
    var commandSecret: String
        get() = prefs.getString(KEY_COMMAND_SECRET, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_COMMAND_SECRET, value.trim()) }

    /**
     * Approved-device credential for the HTTP routes that no longer accept a
     * login-disabled server: panel config/execute and notification forwarding.
     * Minted by the host over the encrypted device socket after approval, so
     * it is never typed in and the kiosk never sees a login screen.
     */
    var deviceToken: String
        get() = prefs.getString(KEY_DEVICE_TOKEN, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_DEVICE_TOKEN, value.trim()) }

    var identityPublicKey: String
        get() = prefs.getString(KEY_IDENTITY_PUBLIC, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_IDENTITY_PUBLIC, value.trim()) }

    var identityPrivateKey: String
        get() = prefs.getString(KEY_IDENTITY_PRIVATE, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_IDENTITY_PRIVATE, value.trim()) }

    var pinnedServerIdentityPublicKey: String
        get() = prefs.getString(KEY_PINNED_SERVER, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_PINNED_SERVER, value.trim()) }

    var forwardingEnabled: Boolean
        get() = prefs.getBoolean(KEY_FORWARDING_ENABLED, true)
        set(value) = prefs.edit { putBoolean(KEY_FORWARDING_ENABLED, value) }

    /** Panel id the Panel feature opens (must be granted to this device). */
    var selectedPanelId: String
        get() = prefs.getString(KEY_SELECTED_PANEL, "")?.trim().orEmpty()
        set(value) = prefs.edit { putString(KEY_SELECTED_PANEL, value.trim()) }

    /**
     * Display name sent with device hello. The device ID stays the stable identifier.
     * Blank values fall back to [DEFAULT_DEVICE_NAME].
     */
    var deviceName: String
        get() = normalizeDeviceName(prefs.getString(KEY_DEVICE_NAME, DEFAULT_DEVICE_NAME))
        set(value) = prefs.edit { putString(KEY_DEVICE_NAME, normalizeDeviceName(value)) }

    /** When true, the app opens the voice dictation screen instead of the text chat. */
    var voiceModeDefault: Boolean
        get() = prefs.getBoolean(KEY_VOICE_MODE_DEFAULT, false)
        set(value) = prefs.edit { putBoolean(KEY_VOICE_MODE_DEFAULT, value) }

    /** When true, launching the app opens the wall panel instead of the text chat. */
    var autoOpenPanel: Boolean
        get() = prefs.getBoolean(KEY_AUTO_OPEN_PANEL, false)
        set(value) = prefs.edit { putBoolean(KEY_AUTO_OPEN_PANEL, value) }

    /** When true, launching the app opens the Authenticator instead of the text chat. */
    var authenticatorDefault: Boolean
        get() = prefs.getBoolean(KEY_AUTHENTICATOR_DEFAULT, false)
        set(value) = prefs.edit { putBoolean(KEY_AUTHENTICATOR_DEFAULT, value) }

    /**
     * Silent overnight self-updates. When true, a nightly job checks the
     * host for a newer APK and installs it while on unmetered Wi-Fi.
     */
    var autoUpdateEnabled: Boolean
        get() = prefs.getBoolean(KEY_AUTO_UPDATE, true)
        set(value) = prefs.edit { putBoolean(KEY_AUTO_UPDATE, value) }

    /** When true, local copies are sent to the host as clipboard triggers. */
    var sendClipboard: Boolean
        get() = prefs.getBoolean(KEY_SEND_CLIPBOARD, false)
        set(value) = prefs.edit { putBoolean(KEY_SEND_CLIPBOARD, value) }

    /** When true, clipboard updates from the host are applied on this device. */
    var receiveClipboard: Boolean
        get() = prefs.getBoolean(KEY_RECEIVE_CLIPBOARD, false)
        set(value) = prefs.edit { putBoolean(KEY_RECEIVE_CLIPBOARD, value) }

    var responseTimeoutSeconds: Int
        get() = prefs.getInt(KEY_RESPONSE_TIMEOUT, DEFAULT_RESPONSE_TIMEOUT_SECONDS)
            .coerceIn(MIN_RESPONSE_TIMEOUT_SECONDS, MAX_RESPONSE_TIMEOUT_SECONDS)
        set(value) = prefs.edit {
            putInt(
                KEY_RESPONSE_TIMEOUT,
                value.coerceIn(MIN_RESPONSE_TIMEOUT_SECONDS, MAX_RESPONSE_TIMEOUT_SECONDS)
            )
        }

    /** Stable ID sent with commands so host-side agent memory stays in one session. */
    fun getOrCreateConversationId(): String {
        val existing = prefs.getString(KEY_CONVERSATION_ID, null)?.trim().orEmpty()
        if (existing.isNotEmpty()) return existing
        return renewConversationId()
    }

    fun renewConversationId(): String {
        val created = UUID.randomUUID().toString()
        prefs.edit { putString(KEY_CONVERSATION_ID, created) }
        return created
    }

    /** @deprecated Use [notificationSecret]; kept for migration from older builds. */
    @Deprecated("Renamed to notificationSecret")
    var secret: String
        get() = notificationSecret
        set(value) {
            notificationSecret = value
        }

    fun endpointUrl(): String = buildEndpointUrl(host, port, useHttps, notificationSecret)

    /** Device-authenticated notification endpoint: the token rides in a header, not the URL. */
    fun deviceEndpointUrl(): String = buildDeviceEndpointUrl(host, port, useHttps)

    fun webSocketUrl(): String = buildWebSocketUrl(host, port, useHttps)

    /** Root site URL for the in-app browser (Features → Open netsocket). */
    fun siteUrl(): String = buildSiteUrl(host, port, useHttps)

    init {
        migrateLegacySecretIfNeeded()
    }

    private fun migrateLegacySecretIfNeeded() {
        if (prefs.contains(KEY_NOTIFICATION_SECRET)) return
        val legacy = prefs.getString(KEY_SECRET_LEGACY, null) ?: return
        prefs.edit {
            putString(KEY_NOTIFICATION_SECRET, legacy)
            remove(KEY_SECRET_LEGACY)
        }
    }

    companion object {
        const val PREFS_NAME = "netsocket_notification"
        const val KEY_HOST = "host"
        const val KEY_PORT = "port"
        const val KEY_USE_HTTPS = "use_https"
        const val KEY_NOTIFICATION_SECRET = "notification_secret"
        const val KEY_COMMAND_SECRET = "command_secret"
        const val KEY_DEVICE_TOKEN = "device_token"
        const val KEY_IDENTITY_PUBLIC = "identity_public_key"
        const val KEY_IDENTITY_PRIVATE = "identity_private_key"
        const val KEY_PINNED_SERVER = "pinned_server_identity_public_key"
        const val KEY_DEVICE_NAME = "device_name"
        const val KEY_FORWARDING_ENABLED = "forwarding_enabled"
        const val KEY_VOICE_MODE_DEFAULT = "voice_mode_default"
        const val KEY_AUTO_OPEN_PANEL = "auto_open_panel"
        const val KEY_AUTHENTICATOR_DEFAULT = "authenticator_default"
        const val KEY_AUTO_UPDATE = "auto_update_enabled"
        const val KEY_SEND_CLIPBOARD = "send_clipboard"
        const val KEY_RECEIVE_CLIPBOARD = "receive_clipboard"
        const val KEY_RESPONSE_TIMEOUT = "response_timeout_seconds"
        const val KEY_CONVERSATION_ID = "conversation_id"
        const val KEY_SELECTED_PANEL = "selected_panel_id"
        /** Pre-chat-app key; migrated into [KEY_NOTIFICATION_SECRET]. */
        private const val KEY_SECRET_LEGACY = "secret"
        const val DEFAULT_HOST = "netsocket.strayfade.com"
        const val DEFAULT_DEVICE_NAME = "Android"
        const val MAX_DEVICE_NAME_LENGTH = 120
        const val DEFAULT_RESPONSE_TIMEOUT_SECONDS = 120
        const val MIN_RESPONSE_TIMEOUT_SECONDS = 5
        const val MAX_RESPONSE_TIMEOUT_SECONDS = 300

        fun normalizeDeviceName(value: String?): String {
            val trimmed = value?.trim().orEmpty().take(MAX_DEVICE_NAME_LENGTH)
            return trimmed.ifEmpty { DEFAULT_DEVICE_NAME }
        }

        fun buildEndpointUrl(
            host: String,
            port: String,
            useHttps: Boolean,
            secret: String
        ): String {
            val scheme = if (useHttps) "https" else "http"
            val normalizedHost = normalizeHost(host)
            val portPart = resolvePort(port, useHttps)?.let { ":$it" }.orEmpty()
            val secretPart = if (secret.isNotBlank()) "/${secret.trim().trim('/')}" else ""
            return "$scheme://$normalizedHost$portPart/v1/postNotification$secretPart"
        }

        /** Canonical device-token notification route (no secret in the path). */
        fun buildDeviceEndpointUrl(
            host: String,
            port: String,
            useHttps: Boolean
        ): String {
            val scheme = if (useHttps) "https" else "http"
            val normalizedHost = normalizeHost(host)
            val portPart = resolvePort(port, useHttps)?.let { ":$it" }.orEmpty()
            return "$scheme://$normalizedHost$portPart/v1/postNotification"
        }

        /** Path devices handshake on. Keep in sync with the launcher gateway's
         *  `^/v1/ws$` public-path rule for the netsocket app; the netsocket WS
         *  server itself accepts any upgrade path, but the gateway only proxies
         *  unauthenticated upgrades on whitelisted paths. */
        const val WS_PATH = "/v1/ws"

        fun buildWebSocketUrl(
            host: String,
            port: String,
            useHttps: Boolean
        ): String {
            val scheme = if (useHttps) "wss" else "ws"
            val normalizedHost = normalizeHost(host)
            val portPart = resolvePort(port, useHttps)?.let { ":$it" }.orEmpty()
            return "$scheme://$normalizedHost$portPart$WS_PATH"
        }

        fun buildSiteUrl(
            host: String,
            port: String,
            useHttps: Boolean
        ): String {
            val scheme = if (useHttps) "https" else "http"
            val normalizedHost = normalizeHost(host)
            val portPart = resolvePort(port, useHttps)?.let { ":$it" }.orEmpty()
            return "$scheme://$normalizedHost$portPart/"
        }

        private fun normalizeHost(host: String): String {
            return host
                .trim()
                .removePrefix("https://")
                .removePrefix("http://")
                .removePrefix("wss://")
                .removePrefix("ws://")
                .trimEnd('/')
                .ifEmpty { DEFAULT_HOST }
        }

        private fun resolvePort(port: String, useHttps: Boolean): Int? {
            val raw = port.trim()
            if (raw.isEmpty()) {
                return null
            }
            val parsed = raw.toIntOrNull() ?: return null
            val defaultPort = if (useHttps) 443 else 80
            return if (parsed == defaultPort) null else parsed
        }
    }
}
