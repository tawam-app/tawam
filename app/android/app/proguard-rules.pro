# Release builds run R8, which drops or renames code that nothing seems to call.
# Rust calls these over JNI (app/rust/src/android.rs), which R8 can't see.

# TawamCore's native methods are looked up by name (Java_app_tawam_mobile_TawamCore_*).
-keepclasseswithmembernames class app.tawam.mobile.TawamCore {
    native <methods>;
}

# Rust seals and unseals the device key through DeviceKey (KeystoreSealer).
-keep class app.tawam.mobile.DeviceKey {
    byte[] seal(byte[]);
    byte[] unseal(byte[]);
}

# Rust calls the listener's methods on whatever listener Kotlin registered.
-keep interface app.tawam.mobile.TawamCore$Listener { *; }
-keep class * implements app.tawam.mobile.TawamCore$Listener {
    void onState(int, java.lang.String);
    void onClipboard(java.lang.String);
    void onNotificationCommand(int, java.lang.String, java.lang.String, java.lang.String);
    void onTransfer(java.lang.String, boolean, java.lang.String, java.lang.String, int, long, long, java.lang.String);
    void onFileSaved(java.lang.String, java.lang.String, java.lang.String);
}
