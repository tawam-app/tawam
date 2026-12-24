import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

// The release key's location and passwords (docs/releasing.md). Never committed, and never on
// GitHub: releases are signed on the maintainer's machine. Without it, release builds are signed
// with the debug key and must not be published.
val keyProperties = Properties().apply {
    val file = rootProject.file("key.properties")
    if (file.exists()) file.inputStream().use { load(it) }
}

android {
    namespace = "app.tawam.mobile"
    compileSdk = flutter.compileSdkVersion
    // Pinned so local, CI and F-Droid builds use the same NDK. Bump deliberately.
    ndkVersion = "28.2.13676358"

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "app.tawam.mobile"
        // You can update the following values to match your application needs.
        // For more information, see: https://flutter.dev/to/review-gradle-config.
        // Android 8: oldest version Tawam supports.
        minSdk = 26
        targetSdk = flutter.targetSdkVersion
        // Uses the version code from pubspec.yaml. When using split APKs, 1000 * ABI_VERSION
        // is added automatically by Flutter. (https://developer.android.com/studio/build/configure-apk-splits#configure-APK-versions)
        // You can force using the value of versionCode by specifying the `-P force-version-code-ignoring-abi=true`
        // flag during build.
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    signingConfigs {
        if (!keyProperties.isEmpty) {
            create("release") {
                storeFile = file(keyProperties.getProperty("storeFile"))
                storePassword = keyProperties.getProperty("storePassword")
                keyAlias = keyProperties.getProperty("keyAlias")
                keyPassword = keyProperties.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            // TAWAM_UNSIGNED=1 builds unsigned, for the release workflow and F-Droid: the APK is
            // signed afterwards (scripts/sign-release.sh, or F-Droid's own key). The debug key keeps
            // `flutter run --release` working without key.properties.
            signingConfig = when {
                System.getenv("TAWAM_UNSIGNED") == "1" -> null
                keyProperties.isEmpty -> signingConfigs.getByName("debug")
                else -> signingConfigs.getByName("release")
            }
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

dependencies {
    // Both already come with Flutter and its plugins; named to use them here.
    implementation("androidx.core:core:1.13.1")
    testImplementation("junit:junit:4.12")
}

flutter {
    source = "../.."
}
