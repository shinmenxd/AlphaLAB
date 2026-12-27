package com.shinmen.alphalab

import android.annotation.SuppressLint
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

class MainActivity : AppCompatActivity() {
    private lateinit var webView: WebView
    private var serverProc: Process? = null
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
        settings.loadWithOverviewMode = true
        settings.setSupportZoom(false)
        settings.builtInZoomControls = false

        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                view: WebView?,
                request: WebResourceRequest?
            ): Boolean {
                val url = request?.url ?: return false
                val host = url.host ?: return false
                if (host == "127.0.0.1" || host == "localhost") {
                    return false
                }
                startActivity(Intent(Intent.ACTION_VIEW, url))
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
        val bin = File(applicationInfo.nativeLibraryDir, "libalphalabs_server.so")
        val dataDir = File(filesDir, "AlphaLAB").apply { mkdirs() }

        Thread {
            if (bin.exists()) {
                try {
                    val pb = ProcessBuilder(bin.absolutePath, "--no-browser")
                    pb.directory(dataDir)
                    pb.environment()["ALPHALAB_DATA_DIR"] = dataDir.absolutePath
                    pb.environment()["ALPHALAB_NO_BROWSER"] = "1"
                    pb.environment()["ALPHALAB_BIND"] = "127.0.0.1:8080"
                    pb.redirectErrorStream(true)
                    serverProc = pb.start()
                } catch (_: Exception) {
                }
            }

            var ready = false
            for (i in 0 until 60) {
                try {
                    val conn = URL("http://127.0.0.1:8080/api/health").openConnection() as HttpURLConnection
                    conn.connectTimeout = 250
                    conn.readTimeout = 250
                    if (conn.responseCode == 200) {
                        ready = true
                        conn.disconnect()
                        break
                    }
                    conn.disconnect()
                } catch (_: Exception) {
                    Thread.sleep(150)
                }
            }

            runOnUiThread {
                if (ready) {
                    webView.loadUrl("http://127.0.0.1:8080")
                } else {
                    webView.loadData(
                        "<html><body style='background:#070708;color:#f5f5f5;font-family:sans-serif;padding:24px'><h2>AlphaLAB failed to start local server</h2></body></html>",
                        "text/html",
                        "utf-8"
                    )
                }
            }
        }.start()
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
        serverProc?.destroy()
        serverProc = null
        super.onDestroy()
    }
}
