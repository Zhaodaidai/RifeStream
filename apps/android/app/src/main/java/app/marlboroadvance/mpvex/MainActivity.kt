package app.marlboroadvance.mpvex

import android.content.Intent
import android.os.Bundle
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.net.toUri
import androidx.lifecycle.lifecycleScope
import app.marlboroadvance.mpvex.rife.*
import app.marlboroadvance.mpvex.ui.player.PlayerActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
  private lateinit var address: EditText
  private lateinit var status: TextView
  private var job: Job? = null
  private var connected = false
  private val prefs by lazy { getSharedPreferences("rife", MODE_PRIVATE) }
  private val player = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
    connected = false
    status.text = "已返回连接页，选择服务端可重新连接"
  }
  private lateinit var servers: LinearLayout
  private lateinit var discoveryStatus: TextView
  private lateinit var scanButton: Button
  private lateinit var scanProgress: android.widget.ProgressBar
  private var discoveryJob: Job? = null
  private val found = linkedSetOf<String>()
  private val ink = android.graphics.Color.rgb(233, 239, 248)
  private val muted = android.graphics.Color.rgb(144, 160, 181)
  private val accent = android.graphics.Color.rgb(126, 223, 201)
  private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()
  private fun surface(color: Int, radius: Float = 22f) = android.graphics.drawable.GradientDrawable().apply {
    setColor(color); cornerRadius = dp(radius.toInt()).toFloat()
    setStroke(dp(1), android.graphics.Color.rgb(43, 58, 76))
  }
  private fun text(value: String, size: Float, color: Int = ink) = TextView(this).apply {
    text = value; textSize = size; setTextColor(color)
    setLineSpacing(dp(4).toFloat(), 1f)
  }
  private fun card(parent: LinearLayout): LinearLayout = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    setPadding(dp(20), dp(20), dp(20), dp(20))
    background = surface(android.graphics.Color.rgb(22, 33, 48))
    parent.addView(this, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(16) })
  }
  private fun action(label: String, primary: Boolean = false, callback: () -> Unit) = Button(this).apply {
    text = label; isAllCaps = false; textSize = 15f; minHeight = dp(52)
    setTextColor(if (primary) android.graphics.Color.rgb(12, 39, 34) else ink)
    backgroundTintList = android.content.res.ColorStateList.valueOf(if (primary) accent else android.graphics.Color.rgb(36, 51, 70))
    setOnClickListener { callback() }
  }
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    title = "rife"
    androidx.core.view.WindowCompat.setDecorFitsSystemWindows(window, false)
    androidx.core.view.WindowCompat.getInsetsController(window, window.decorView).apply {
      isAppearanceLightStatusBars = false; isAppearanceLightNavigationBars = false
    }
    val scroll = android.widget.ScrollView(this).apply {
      isFillViewport = true
      background = android.graphics.drawable.GradientDrawable(
        android.graphics.drawable.GradientDrawable.Orientation.TL_BR,
        intArrayOf(android.graphics.Color.rgb(15, 29, 42), android.graphics.Color.rgb(9, 15, 25)))
    }
    val layout = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL; setPadding(dp(24), dp(28), dp(24), dp(24))
    }
    scroll.addView(layout)
    androidx.core.view.ViewCompat.setOnApplyWindowInsetsListener(scroll) { view, insets ->
      val bars = insets.getInsets(androidx.core.view.WindowInsetsCompat.Type.systemBars() or androidx.core.view.WindowInsetsCompat.Type.ime())
      view.setPadding(bars.left, bars.top, bars.right, bars.bottom); insets
    }
    layout.addView(text("rife  /  CONNECT", 12f, accent).apply { letterSpacing = .16f })
    layout.addView(text("让好画面，\n随你而来。", 32f).apply {
      typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL)
      setPadding(0, dp(18), 0, dp(12))
    })
    layout.addView(text("连接同一局域网的电脑，即可在手机上继续播放。", 15f, muted).apply { setPadding(0, 0, 0, dp(28)) })
    val nearby = card(layout)
    val heading = LinearLayout(this).apply { gravity = android.view.Gravity.CENTER_VERTICAL }
    heading.addView(text("附近的服务端", 19f), LinearLayout.LayoutParams(0, -2, 1f))
    scanButton = action("重新搜索") { discover() }
    heading.addView(scanButton)
    nearby.addView(heading)
    discoveryStatus = text("正在寻找同一网络中的 rife…", 13f, muted).apply { setPadding(0, dp(12), 0, dp(12)) }
    nearby.addView(discoveryStatus)
    scanProgress = android.widget.ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
      isIndeterminate = true; indeterminateTintList = android.content.res.ColorStateList.valueOf(accent)
    }
    nearby.addView(scanProgress, LinearLayout.LayoutParams(-1, dp(3)))
    servers = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    nearby.addView(servers)
    val manual = card(layout)
    manual.addView(text("手动连接", 19f))
    manual.addView(text("也可以填写电脑的 IP 地址与端口", 13f, muted).apply { setPadding(0, dp(6), 0, dp(12)) })
    address = EditText(this).apply {
      hint = "192.168.1.10:10000"; setSingleLine()
      setText(prefs.getString("server", "")); setTextColor(ink); setHintTextColor(muted)
      textSize = 16f; setPadding(dp(14), dp(12), dp(14), dp(12))
      background = surface(android.graphics.Color.rgb(13, 23, 36), 12f)
      inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI
      imeOptions = android.view.inputmethod.EditorInfo.IME_ACTION_GO
      setOnEditorActionListener { _, action, _ ->
        if (action == android.view.inputmethod.EditorInfo.IME_ACTION_GO) { connect(); true } else false
      }
      contentDescription = "服务端地址"
    }
    manual.addView(address, LinearLayout.LayoutParams(-1, dp(54)))
    manual.addView(action("连接并播放", true) { connect() }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(14) })
    val connection = card(layout)
    connection.addView(text("连接状态", 12f, accent).apply { letterSpacing = .08f })
    status = text("选择附近的电脑，或输入地址开始连接。", 14f).apply { setPadding(0, dp(10), 0, dp(12)) }
    connection.addView(status)
    layout.addView(text("电脑与手机需处于同一网络\n未发现设备？请确认电脑端已启动，或使用手动连接。", 12f, muted).apply { gravity = android.view.Gravity.CENTER })
    setContentView(scroll)
    connected = prefs.getString("server", "").orEmpty().isNotBlank() && savedInstanceState == null
  }
  override fun onStart() {
    super.onStart()
    discover()
    if (connected) connect()
  }
  override fun onStop() { job?.cancel(); discoveryJob?.cancel(); super.onStop() }
  private fun discover() {
    discoveryJob?.cancel()
    found.clear(); servers.removeAllViews()
    scanProgress.visibility = android.view.View.VISIBLE
    scanButton.isEnabled = false
    discoveryStatus.text = "正在搜索同一局域网中的电脑…"
    discoveryJob = lifecycleScope.launch {
      try {
        RifeDiscovery.scan(prefs.getString("server", null)) { server ->
          // Confirm this really is a compatible, reachable HTTP server before showing it.
          val reachable = try {
            kotlinx.coroutines.withTimeoutOrNull(1800) { RifeClient(server.base).state(); true } == true
          } catch (e: CancellationException) { throw e } catch (_: Exception) { false }
          if (reachable) kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) {
            if (found.add(server.base)) {
              discoveryStatus.text = "已发现 ${found.size} 台电脑，点击即可连接"
              servers.addView(action("${server.name}  →\n${server.base.removePrefix("http://").removeSuffix("/")}") {
                address.setText(server.base); connect()
              }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
            }
          }
        }
        discoveryStatus.text = if (found.isEmpty()) "暂未发现服务端，可重新搜索或手动连接" else "已发现 ${found.size} 台电脑，点击即可连接"
      } catch (e: CancellationException) { throw e }
        catch (_: Exception) { discoveryStatus.text = "搜索暂不可用，请检查网络或手动连接" }
      finally {
        if (kotlinx.coroutines.currentCoroutineContext().isActive) {
          scanProgress.visibility = android.view.View.GONE
          scanButton.isEnabled = true
        }
      }
    }
  }
  private fun connect() {
    val base = try { RifeProtocol.server(address.text.toString()) } catch (e: Exception) { status.text = e.message; return }
    prefs.edit().putString("server", base).apply()
    status.text = "正在连接…"
    connected = true; job?.cancel()
    job = lifecycleScope.launch {
      val client = RifeClient(base)
      while (isActive && connected) {
        try {
          val state = client.state()
          status.text = state.error ?: if (!state.mobile) "已连接，等待服务端切换至手机播放" else "已连接，等待当前视频流就绪…"
          if (state.mobile && state.media != null) {
            connected = false
            player.launch(Intent(this@MainActivity, PlayerActivity::class.java).apply {
              action = Intent.ACTION_VIEW; data = state.media.toUri(); putExtra("title", state.title)
              putExtra(RifeProtocol.SERVER_EXTRA, base); putExtra("launch_source", "rife")
            })
            return@launch
          }
        } catch (e: CancellationException) { throw e }
          catch (e: Exception) { status.text = "连接失败，正在重试：${e.message}" }
        delay(1000)
      }
    }
  }
}
