package com.strayfade.netsocket.notification

import android.os.Bundle
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import com.strayfade.netsocket.notification.databinding.ActivitySettingsGeneralBinding

class GeneralSettingsActivity : AppCompatActivity() {
    private lateinit var binding: ActivitySettingsGeneralBinding
    private lateinit var prefs: Prefs

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivitySettingsGeneralBinding.inflate(layoutInflater)
        setContentView(binding.root)
        SettingsUi.applyInsets(this, binding.rootContainer)
        prefs = Prefs(this)

        binding.hostInput.setText(prefs.host)
        binding.portInput.setText(prefs.port)
        binding.httpsSwitch.isChecked = prefs.useHttps
        binding.voiceDefaultSwitch.isChecked = prefs.voiceModeDefault
        binding.autoUpdateSwitch.isChecked = prefs.autoUpdateEnabled
        binding.autoOpenPanelSwitch.isChecked = prefs.autoOpenPanel
        binding.authenticatorDefaultSwitch.isChecked = prefs.authenticatorDefault
        binding.sendClipboardSwitch.isChecked = prefs.sendClipboard
        binding.receiveClipboardSwitch.isChecked = prefs.receiveClipboard
        binding.deviceNameInput.setText(prefs.deviceName)
        binding.deviceIdValue.text = DeviceId.get(this)
        updatePreview()

        binding.hostInput.setOnFocusChangeListener { _, hasFocus ->
            if (!hasFocus) updatePreview()
        }
        binding.portInput.setOnFocusChangeListener { _, hasFocus ->
            if (!hasFocus) updatePreview()
        }
        binding.httpsSwitch.setOnCheckedChangeListener { _, _ -> updatePreview() }

        binding.backButton.setOnClickListener { finish() }
        binding.saveButton.setOnClickListener { save() }
    }

    private fun updatePreview() {
        binding.wsEndpointPreview.text = Prefs.buildWebSocketUrl(
            host = binding.hostInput.text?.toString().orEmpty(),
            port = binding.portInput.text?.toString().orEmpty(),
            useHttps = binding.httpsSwitch.isChecked
        )
    }

    private fun save() {
        prefs.host = binding.hostInput.text?.toString().orEmpty()
        prefs.port = binding.portInput.text?.toString().orEmpty()
        prefs.useHttps = binding.httpsSwitch.isChecked
        prefs.voiceModeDefault = binding.voiceDefaultSwitch.isChecked
        prefs.autoUpdateEnabled = binding.autoUpdateSwitch.isChecked
        prefs.autoOpenPanel = binding.autoOpenPanelSwitch.isChecked
        prefs.authenticatorDefault = binding.authenticatorDefaultSwitch.isChecked
        prefs.sendClipboard = binding.sendClipboardSwitch.isChecked
        prefs.receiveClipboard = binding.receiveClipboardSwitch.isChecked
        ClipboardBridge.syncWatch(this)
        AppUpdater.reschedule(this)
        prefs.deviceName = binding.deviceNameInput.text?.toString().orEmpty()
        binding.deviceNameInput.setText(prefs.deviceName)
        updatePreview()
        HostConnection.reconnect()
        KeepAliveService.start(this)
        Toast.makeText(this, R.string.settings_saved, Toast.LENGTH_SHORT).show()
        if (prefs.sendClipboard && ClipboardAccessibility.isRequired() && !ClipboardAccessibility.isEnabled(this)) {
            AlertDialog.Builder(this)
                .setTitle(R.string.clipboard_accessibility_title)
                .setMessage(R.string.clipboard_accessibility_message)
                .setPositiveButton(R.string.clipboard_accessibility_open) { _, _ ->
                    ClipboardAccessibility.openSettings(this)
                }
                .setNegativeButton(android.R.string.cancel, null)
                .show()
        }
    }
}
