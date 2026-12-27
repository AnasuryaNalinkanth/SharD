// SharD for iPhone and iPad: a web view showing the same interface as on the
// desktop, from the Rust core's server inside this app (rust/ios). What the
// page can't do by itself (saving files, opening other apps) goes through the
// "shard" message handler, which frontend/src/phone.ts uses.
// Only Apple's own frameworks; build-ios.sh compiles this file and Shrinker.swift.

import AVFoundation
import SafariServices
import UIKit
import WebKit

@main
final class App: UIResponder, UIApplicationDelegate {}

final class Scene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private let main = Main()

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.rootViewController = main
        window.makeKeyAndVisible()
        self.window = window
    }

    func sceneWillEnterForeground(_ scene: UIScene) { main.wake() }
    func sceneDidEnterBackground(_ scene: UIScene) {
        Shrinker.wentToBackground()
        main.finishInBackground()
    }
}

/// What the Rust core answers.
enum Core {
    struct Status: Decodable {
        var busy = false
        var signed_in = false
    }

    private static func text(_ s: UnsafeMutablePointer<CChar>?) -> String {
        guard let s else { return "" }
        defer { shard_free(s) }
        return String(cString: s)
    }

    static func start(_ dir: URL) -> String { text(shard_start(dir.path)) }
    static func status() -> Status { (try? JSONDecoder().decode(Status.self, from: Data(text(shard_status()).utf8))) ?? Status() }
}

final class Main: UIViewController {
    private var web: WKWebView?
    private var home: URL?
    private var barColor = UIColor.black
    private var background = UIBackgroundTaskIdentifier.invalid
    private var watching: Timer?

    /// SharD's own files: not in the Files app, and not in the phone's backups, because the key is among them.
    private static let data: URL = {
        var dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("SharD", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? dir.setResourceValues(values)
        return dir
    }()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = barColor
        setenv("HOSTNAME", UIDevice.current.name, 1) // how this phone is called on the person's other devices
        DispatchQueue.global(qos: .userInitiated).async {
            let url = Core.start(Main.data)
            DispatchQueue.main.async {
                self.home = URL(string: url)
                self.show()
            }
        }
    }

    private func show() {
        let config = WKWebViewConfiguration()
        config.allowsInlineMediaPlayback = true
        config.mediaTypesRequiringUserActionForPlayback = [] // the next song starts by itself
        config.preferences.isElementFullscreenEnabled = true
        config.userContentController.addScriptMessageHandler(self, contentWorld: .page, name: "shard")
        let web = WKWebView(frame: .zero, configuration: config)
        web.isOpaque = false
        web.backgroundColor = .clear
        web.scrollView.isScrollEnabled = false // the page scrolls its own parts
        web.scrollView.contentInsetAdjustmentBehavior = .never
        web.navigationDelegate = self
        web.uiDelegate = self
        web.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(web)
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            web.topAnchor.constraint(equalTo: safe.topAnchor), web.bottomAnchor.constraint(equalTo: safe.bottomAnchor),
            web.leadingAnchor.constraint(equalTo: safe.leadingAnchor), web.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
        ])
        let back = UIScreenEdgePanGestureRecognizer(target: self, action: #selector(swipedBack))
        back.edges = .left
        view.addGestureRecognizer(back)
        self.web = web
        load()
        #if TRY
        Task { await followTheWalkthrough() }
        #endif
    }

    private func load() {
        if let home { web?.load(URLRequest(url: home)) }
    }

    @objc private func swipedBack(_ swipe: UIScreenEdgePanGestureRecognizer) {
        if swipe.state == .ended { web?.evaluateJavaScript("window.__shardBack && window.__shardBack()") }
    }

    override var preferredStatusBarStyle: UIStatusBarStyle {
        var white: CGFloat = 0
        barColor.getWhite(&white, alpha: nil)
        return white > 0.5 ? .darkContent : .lightContent
    }

    /// Why the screen stays on: transfers the page told about, and a video being shrunk.
    private static var awake = (page: false, video: false) {
        didSet { UIApplication.shared.isIdleTimerDisabled = awake.page || awake.video } // a sleeping phone would stop them
    }

    nonisolated static func stayAwake(for video: Bool) { DispatchQueue.main.async { awake.video = video } }

    // --- in and out of the background ---

    func wake() {
        endBackground()
        DispatchQueue.global(qos: .userInitiated).async { shard_wake() }
    }

    /// iOS gives an app about half a minute to finish what it is doing.
    func finishInBackground() {
        guard Core.status().busy, background == .invalid else { return }
        background = UIApplication.shared.beginBackgroundTask { [weak self] in self?.endBackground() }
        Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] timer in
            guard let self, self.background != .invalid else { return timer.invalidate() }
            if !Core.status().busy { self.endBackground() }
        }
    }

    private func endBackground() {
        guard background != .invalid else { return }
        UIApplication.shared.endBackgroundTask(background)
        background = .invalid
    }

    // --- links ---

    private static func allowed(_ url: URL) -> Bool {
        guard url.scheme == "https", let host = url.host else { return false }
        return host == "discord.com" || host == "www.discord.com" || (host == "github.com" && url.path.hasPrefix("/AnasuryaNalinkanth/SharD/"))
    }

    private func open(_ url: URL) -> Bool {
        guard Main.allowed(url) else { return false }
        guard url.path.hasPrefix("/oauth2/") else {
            UIApplication.shared.open(url)
            return true
        }
        // Discord's answer comes to the server in this app, which iOS would put to
        // sleep behind another one. So this browser opens on top of SharD.
        let browser = SFSafariViewController(url: url)
        browser.delegate = self
        present(browser, animated: true)
        if !Core.status().signed_in {
            watching = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self, weak browser] timer in
                guard browser?.presentingViewController != nil || browser?.isBeingPresented == true else { return timer.invalidate() }
                if Core.status().signed_in {
                    timer.invalidate()
                    self?.dismiss(animated: true)
                }
            }
        }
        return true
    }

    // --- files ---

    /// A free name in SharD's folder of the Files app, or nil when nothing can be written there.
    private func freePath(_ name: String) -> String? {
        let folder = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let file = URL(fileURLWithPath: (name as NSString).lastPathComponent)
        let (stem, ext) = (file.deletingPathExtension().lastPathComponent, file.pathExtension)
        for i in 0..<1000 {
            let numbered = i == 0 ? file.lastPathComponent : "\(stem) (\(i))" + (ext.isEmpty ? "" : ".\(ext)")
            let path = folder.appendingPathComponent(numbered).path
            if !FileManager.default.fileExists(atPath: path) {
                return FileManager.default.isWritableFile(atPath: folder.path) ? path : nil
            }
        }
        return nil
    }

    /// iOS's own list: save to Photos or Files, AirDrop, or open in an app. Only
    /// for the verified copies the core makes for this.
    private func share(_ path: String) -> Bool {
        let file = URL(fileURLWithPath: path).resolvingSymlinksInPath()
        let folder = Main.data.appendingPathComponent("open", isDirectory: true).resolvingSymlinksInPath()
        guard file.path.hasPrefix(folder.path + "/"), FileManager.default.fileExists(atPath: file.path) else { return false }
        // the copy is called "<8 characters of its id> <name>"; other apps get the plain name
        let files = FileManager.default
        let named = files.temporaryDirectory.appendingPathComponent("share", isDirectory: true)
        try? files.removeItem(at: named)
        try? files.createDirectory(at: named, withIntermediateDirectories: true)
        let plain = named.appendingPathComponent(String(file.lastPathComponent.dropFirst(9)))
        let linked = (try? files.linkItem(at: file, to: plain)) != nil
        let sheet = UIActivityViewController(activityItems: [linked ? plain : file], applicationActivities: nil)
        if let popover = sheet.popoverPresentationController { // iPad
            popover.sourceView = view
            popover.sourceRect = CGRect(x: view.bounds.midX, y: view.bounds.midY, width: 0, height: 0)
            popover.permittedArrowDirections = []
        }
        present(sheet, animated: true)
        return true
    }

    private func paintBars(_ rgb: String) {
        let parts = rgb.split(whereSeparator: { !"0123456789.".contains($0) }).compactMap { Double($0) }
        guard rgb.hasPrefix("rgb"), parts.count >= 3 else { return }
        barColor = UIColor(red: parts[0] / 255, green: parts[1] / 255, blue: parts[2] / 255, alpha: 1)
        view.backgroundColor = barColor
        setNeedsStatusBarAppearanceUpdate()
    }
}

/// What the page can ask for: `[name, argument]`.
extension Main: WKScriptMessageHandlerWithReply {
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage, replyHandler: @escaping (Any?, String?) -> Void) {
        guard message.frameInfo.isMainFrame, message.frameInfo.securityOrigin.host == home?.host, message.frameInfo.securityOrigin.port == home?.port,
            let ask = message.body as? [Any], ask.count == 2, let what = ask[0] as? String
        else { return replyHandler(nil, "Not allowed") }
        let text = ask[1] as? String ?? ""
        let on = ask[1] as? Bool ?? false
        switch what {
        case "savePath": replyHandler(freePath(text) ?? "", nil)
        case "openFile": replyHandler(share(text), nil)
        case "openLink": replyHandler(URL(string: text).map(open) ?? false, nil)
        case "playing":
            if on {
                try? AVAudioSession.sharedInstance().setCategory(.playback)
                try? AVAudioSession.sharedInstance().setActive(true)
            }
            replyHandler(nil, nil)
        case "working":
            Main.awake.page = on
            replyHandler(nil, nil)
        case "barColor":
            paintBars(text)
            replyHandler(nil, nil)
        default: replyHandler(nil, "Unknown")
        }
    }
}

extension Main: WKNavigationDelegate, WKUIDelegate, SFSafariViewControllerDelegate {
    /// SharD's page stays; anything else is a link for the browser.
    func webView(_ web: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { return decisionHandler(.cancel) }
        if url.absoluteString == "about:blank" || (url.scheme == "http" && url.host == home?.host && url.port == home?.port) { return decisionHandler(.allow) }
        _ = open(url)
        decisionHandler(.cancel)
    }

    func webView(_ web: WKWebView, createWebViewWith config: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let url = action.request.url { _ = open(url) }
        return nil
    }

    /// iOS took the page's memory back: open it again.
    func webViewWebContentProcessDidTerminate(_ web: WKWebView) { load() }
}

#if TRY
/// Only in the build for Apple's simulator: installer/try/ios.mjs sends scripts
/// to run in the page, because nothing else can press its buttons.
extension Main {
    private func followTheWalkthrough() async {
        let guide = URL(string: "http://127.0.0.1:9912/")!
        var answer = URLRequest(url: guide)
        answer.httpMethod = "POST"
        answer.httpBody = Data("{}".utf8)
        answer.timeoutInterval = 600
        while true {
            // a script sent into the empty page before SharD's would be lost
            guard let page = web, page.url?.host == home?.host, !page.isLoading else {
                try? await Task.sleep(nanoseconds: 200_000_000)
                continue
            }
            guard let (step, response) = try? await URLSession.shared.data(for: answer), let web else {
                try? await Task.sleep(nanoseconds: 500_000_000)
                continue
            }
            var result: [String: Any] = ["step": (response as? HTTPURLResponse)?.value(forHTTPHeaderField: "x-step") ?? ""]
            do {
                result["value"] = try await web.callAsyncJavaScript(String(decoding: step, as: UTF8.self), contentWorld: .page) ?? NSNull()
            } catch {
                result["error"] = (error as NSError).userInfo["WKJavaScriptExceptionMessage"] as? String ?? "\(error)"
            }
            answer.httpBody = try? JSONSerialization.data(withJSONObject: result)
        }
    }
}
#endif
