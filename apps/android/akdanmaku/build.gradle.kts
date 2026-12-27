plugins { id("com.android.library") }
android {
  namespace = "com.kuaishou.akdanmaku"
  compileSdk = 37
  defaultConfig { minSdk = 26 }
  buildFeatures { buildConfig = true }
  compileOptions {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
  }
}
dependencies {
  testImplementation("junit:junit:4.13.2")
  implementation("com.badlogicgames.gdx:gdx:1.10.0")
  implementation("com.badlogicgames.ashley:ashley:1.7.3")
  implementation("androidx.core:core-ktx:1.17.0")
}
