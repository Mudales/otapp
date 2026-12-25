package com.mudales.otapp

import android.app.Activity
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Color
import android.os.PersistableBundle
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.core.view.WindowCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.security.KeyStore
import java.security.spec.MGF1ParameterSpec
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

@InvokeArg
class StoreArgs {
  lateinit var key: String
  var value: String = ""
}

/** Values encrypted with an AES-256-GCM key that never leaves the Android Keystore. */
@TauriPlugin
class SecureStorePlugin(private val activity: Activity) : Plugin(activity) {
  private val prefs = activity.getSharedPreferences("otapp", Context.MODE_PRIVATE)

  @Command
  fun get(invoke: Invoke) = reply(invoke) {
    val key = invoke.parseArgs(StoreArgs::class.java).key
    // Errors are passed on, never treated as "nothing stored": that would end in an overwrite
    JSObject().put("value", read(key) ?: importFromFlet(key))
  }

  @Command
  fun set(invoke: Invoke) = reply(invoke) {
    val args = invoke.parseArgs(StoreArgs::class.java)
    write(args.key, args.value)
    JSObject()
  }

  @Command
  fun copy(invoke: Invoke) = reply(invoke) {
    val clip = ClipData.newPlainText("OTP", invoke.parseArgs(StoreArgs::class.java).value)
    // ClipDescription.EXTRA_IS_SENSITIVE, which older Android versions ignore
    clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
    (activity.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(clip)
    JSObject()
  }

  @Command
  fun theme(invoke: Invoke) = reply(invoke) {
    val dark = invoke.parseArgs(StoreArgs::class.java).key == "dark"
    activity.runOnUiThread {
      val window = activity.window
      window.decorView.setBackgroundColor(Color.parseColor(if (dark) "#08090A" else "#F5F6F6"))
      WindowCompat.getInsetsController(window, window.decorView).apply {
        isAppearanceLightStatusBars = !dark
        isAppearanceLightNavigationBars = !dark
      }
    }
    JSObject()
  }

  private fun reply(invoke: Invoke, action: () -> JSObject) {
    try {
      invoke.resolve(action())
    } catch (e: Exception) {
      invoke.reject(e.message ?: e.javaClass.simpleName)
    }
  }

  private fun masterKey(create: Boolean): SecretKey {
    val alias = "otapp.store"
    val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (keyStore.getKey(alias, null) as SecretKey?)?.let { return it }
    // A new key could never open what an old one encrypted
    check(create) { "The key for the stored accounts is missing" }
    return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
      init(
        KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
          .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
          .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
          .setKeySize(256)
          .build()
      )
      generateKey()
    }
  }

  private fun read(key: String): String? {
    val data = Base64.decode(prefs.getString(key, null) ?: return null, Base64.NO_WRAP)
    val cipher = Cipher.getInstance("AES/GCM/NoPadding")
    cipher.init(Cipher.DECRYPT_MODE, masterKey(false), GCMParameterSpec(128, data, 0, 12))
    return String(cipher.doFinal(data, 12, data.size - 12))
  }

  private fun write(key: String, value: String) {
    val cipher = Cipher.getInstance("AES/GCM/NoPadding")
    cipher.init(Cipher.ENCRYPT_MODE, masterKey(prefs.all.isEmpty()))
    val data = cipher.iv + cipher.doFinal(value.toByteArray())
    check(prefs.edit().putString(key, Base64.encodeToString(data, Base64.NO_WRAP)).commit()) {
      "The phone couldn't write to its storage"
    }
  }

  // ---- What versions up to 0.3.0 (built with Flet) saved ----

  private fun importFromFlet(key: String): String? {
    val plainFile = File(activity.filesDir, "data/otp_secrets.json")
    val value = when (key) {
      "accounts" -> readFletSecureStorage() ?: plainFile.takeIf { it.exists() }?.readText()
      "theme" -> readFletPreference("flutter.otapp.theme_mode")
      "app_lock" -> readFletPreference("flutter.otapp.app_lock")
      else -> null
    }
    if (value.isNullOrEmpty()) return null
    write(key, value)
    // The encrypted Flet copy stays as a safety net; only the plain-text one is removed
    if (key == "accounts" && read(key) == value) plainFile.delete()
    return value
  }

  private fun readFletPreference(key: String) =
    activity.getSharedPreferences("FlutterSharedPreferences", Context.MODE_PRIVATE).getString(key, null)

  /** flutter_secure_storage 10: an AES-GCM key, itself wrapped with an RSA-OAEP Keystore key. */
  private fun readFletSecureStorage(): String? {
    val value = activity.getSharedPreferences("FlutterSecureStorage", Context.MODE_PRIVATE)
      .getString("VGhpcyBpcyB0aGUgcHJlZml4IGZvciBhIHNlY3VyZSBzdG9yYWdlCg_otapp.accounts", null) ?: return null
    val wrapped = activity.getSharedPreferences("FlutterSecureKeyStorage", Context.MODE_PRIVATE)
      .getString("AESVGhpcyBpcyB0aGUga2V5IGZvciBhIHNlY3VyZSBzdG9yYWdlIEFFUyBLZXkK", null)
    val rsaKey = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
      .getKey("${activity.packageName}.FlutterSecureStoragePluginKeyOAEP", null)
    check(wrapped != null && rsaKey != null) { "The key for the previous version's accounts is missing" }

    val rsa = Cipher.getInstance("RSA/ECB/OAEPPadding", "AndroidKeyStoreBCWorkaround")
    rsa.init(
      Cipher.UNWRAP_MODE, rsaKey,
      OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)
    )
    val aesKey = rsa.unwrap(Base64.decode(wrapped, Base64.DEFAULT), "AES", Cipher.SECRET_KEY)
    val data = Base64.decode(value, Base64.DEFAULT)
    val aes = Cipher.getInstance("AES/GCM/NoPadding")
    aes.init(Cipher.DECRYPT_MODE, aesKey, GCMParameterSpec(128, data, 0, 12))
    return String(aes.doFinal(data, 12, data.size - 12))
  }
}
