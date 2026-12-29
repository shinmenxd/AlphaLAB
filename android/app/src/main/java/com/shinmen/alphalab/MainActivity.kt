package com.shinmen.alphalab

import android.annotation.SuppressLint
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.SystemClock
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

class MainActivity : AppCompatActivity() {
    private lateinit var webView: WebView
    @Volatile private var serverProc: Process? = null
    @Volatile private var closed = false
    private var fileCallback: ValueCallback<Array<Uri>>? = null

    private val filePicker =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val data = result.data
            val uris = WebChromeClient.FileChooserParams.parseResult(result.resultCode, data)
            fileCallback?.onReceiveValue(uris)
            fileCallback = null
        }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        webView = WebView(this)
        webView.setBackgroundColor(0xFF09090D.toInt())
        setContentView(webView)

        val settings = webView.settings
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.allowFileAccess = false
        settings.useWideViewPort = true
        settings.setSupportZoom(true)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false

        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                view: WebView?,
                request: WebResourceRequest?
            ): Boolean {
                val url = request?.url ?: return false
                if (url.scheme == "http" && url.host == "127.0.0.1" && url.port == SERVER_PORT) {
                    return false
                }
                if (url.scheme in listOf("http", "https", "mailto")) {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, url)) }
                }
                return true
            }
        }

        webView.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                view: WebView?,
                callback: ValueCallback<Array<Uri>>?,
                params: FileChooserParams?
            ): Boolean {
                fileCallback?.onReceiveValue(null)
                fileCallback = callback
                val intent = params?.createIntent() ?: return false
                return try {
                    filePicker.launch(intent)
                    true
                } catch (_: Exception) {
                    fileCallback = null
                    false
                }
            }
        }

        startLocalServerAndLoad()
    }

    private fun startLocalServerAndLoad() {
        webView.loadData(
            """<meta name="viewport" content="width=device-width,initial-scale=1">
               <body style="background:#09090d;color:#eee;font:16px sans-serif;padding:24px">
               Starting AlphaLAB…</body>""".trimIndent(),
            "text/html",
            "UTF-8",
        )
        val bin = File(applicationInfo.nativeLibraryDir, "libalphalabs_server.so")
        val dataDir = File(filesDir, "AlphaLAB").apply { mkdirs() }

        Thread {
            val process = try {
                ProcessBuilder(bin.absolutePath, "--no-browser")
                    .directory(dataDir)
                    .redirectErrorStream(true)
                    .also {
                        it.environment()["ALPHALAB_DATA_DIR"] = dataDir.absolutePath
                        it.environment()["ALPHALAB_NO_BROWSER"] = "1"
                        it.environment()["ALPHALAB_BIND"] = "127.0.0.1:$SERVER_PORT"
                    }.start()
            } catch (_: IOException) {
                showStartupFailure()
                return@Thread
            }

            serverProc = process
            if (closed) {
                process.destroy()
                return@Thread
            }
            drainServerOutput(process)

            val deadline = SystemClock.elapsedRealtime() + 45_000L
            while (!closed && process.isAlive && SystemClock.elapsedRealtime() < deadline) {
                if (serverIsReady()) {
                    runOnUiThread {
                        if (!closed) webView.loadUrl(SERVER_URL)
                    }
                    return@Thread
                }
                Thread.sleep(250)
            }
            process.destroy()
            showStartupFailure()
        }.start()
    }

    private fun drainServerOutput(process: Process) {
        Thread {
            try {
                process.inputStream.use { stream ->
                    val buffer = ByteArray(4096)
                    // A full process output pipe can stop the server from serving requests.
                    while (stream.read(buffer) != -1) { /* discard local logs */ }
                }
            } catch (_: IOException) {
                // The process closes its output when the activity exits.
            }
        }.start()
    }

    private fun serverIsReady(): Boolean {
        val conn = URL("$SERVER_URL/api/health").openConnection() as HttpURLConnection
        return try {
            conn.connectTimeout = 400
            conn.readTimeout = 400
            conn.responseCode == 200
        } catch (_: IOException) {
            false
        } finally {
            conn.disconnect()
        }
    }

    private fun showStartupFailure() {
        runOnUiThread {
            if (closed || isFinishing) return@runOnUiThread
            AlertDialog.Builder(this)
                .setTitle("AlphaLAB did not start")
                .setMessage("The local server could not open. Retry to start it again.")
                .setPositiveButton("Retry") { _, _ -> startLocalServerAndLoad() }
                .setNegativeButton("Close") { _, _ -> finish() }
                .setOnCancelListener { finish() }
                .show()
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (this::webView.isInitialized && webView.canGoBack()) {
            webView.goBack()
        } else {
            super.onBackPressed()
        }
    }

    override fun onDestroy() {
        closed = true
        fileCallback?.onReceiveValue(null)
        fileCallback = null
        serverProc?.destroy()
        serverProc = null
        webView.destroy()
        super.onDestroy()
    }

    private companion object {
        const val SERVER_PORT = 8080
        const val SERVER_URL = "http://127.0.0.1:$SERVER_PORT"
    }
}
