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
    status.text = "已返回连接界面，点击连接继续跟随服务端"
  }
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    title = "rife"
    val padding = (24 * resources.displayMetrics.density).toInt()
    val layout = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(padding, padding * 2, padding, padding) }
    layout.addView(TextView(this).apply { text = "rife ${BuildConfig.VERSION_NAME}"; textSize = 26f })
    layout.addView(TextView(this).apply { text = "连接服务端，自动跟随换集。10-bit HEVC 保持原位深。"; textSize = 16f; setPadding(0,padding,0,padding) })
    address = EditText(this).apply { hint = "服务端 IP，例如 192.168.10.184"; setSingleLine(); setText(prefs.getString("server", "")); inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI }
    layout.addView(address)
    layout.addView(Button(this).apply { text = "连接并播放"; setOnClickListener { connect() } })
    layout.addView(Button(this).apply { text = "断开连接"; setOnClickListener { connected = false; job?.cancel(); status.text = "已断开；服务端播放不受影响" } })
    status = TextView(this).apply { text = "默认端口 10000，也可填写 IP:端口。服务端需选择手机播放。"; textSize = 16f; setPadding(0,padding,0,0) }
    layout.addView(status)
    setContentView(layout)
    connected = prefs.getString("server", "").orEmpty().isNotBlank() && savedInstanceState == null
  }
  override fun onStart() { super.onStart(); if (connected) connect() }
  override fun onStop() { job?.cancel(); super.onStop() }
  private fun connect() {
    val base = try { RifeProtocol.server(address.text.toString()) } catch (e: Exception) { status.text = e.message; return }
    prefs.edit().putString("server", base).apply()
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
