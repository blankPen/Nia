import UIKit

enum Endpoints {
    /// The relay this app talks to. Overridable per build through the
    /// `NIARelayURL` Info.plist key (a self-hosted relay's address) and, in
    /// debug builds, through the `-edge` launch argument. The default is the
    /// deployment's own relay.
    static var edgeURL: URL {
        #if DEBUG
        if let edge = Endpoints.debugOverride("-edge", key: "debugEdgeURL"), let url = URL(string: edge) {
            return url
        }
        #endif
        if let configured = Bundle.main.object(forInfoDictionaryKey: "NIARelayURL") as? String,
           let url = URL(string: configured), !configured.isEmpty {
            return url
        }
        return URL(string: "http://49.235.61.172:27641/")!
    }
    #if DEBUG
    /// A launch argument that sticks: `-edge <url>` points the app at
    /// another stack (staging) and is remembered, so reopening it from the
    /// home screen stays there. `-edge prod` goes back.
    static func debugOverride(_ flag: String, key: String) -> String? {
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: flag), i + 1 < args.count {
            let value = args[i + 1]
            if value == "prod" {
                UserDefaults.standard.removeObject(forKey: key)
                return nil
            }
            UserDefaults.standard.set(value, forKey: key)
            return value
        }
        return UserDefaults.standard.string(forKey: key)
    }
    #endif
}

/// Signed out: the welcome page, as on the desktop — the mark, a line, and
/// "Get started" into the first steps (a look, then pairing).
final class SignInViewController: UIViewController {
    private let app: AppModel

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        let wallpaper = WallpaperView()
        wallpaper.frame = view.bounds
        wallpaper.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(wallpaper)
        let mark = UIImageView(image: UIComponents.niaMark)
        mark.tintColor = Palette.text
        mark.contentMode = .scaleAspectFit
        mark.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            mark.widthAnchor.constraint(equalToConstant: 53),
            mark.heightAnchor.constraint(equalToConstant: 53),
        ])
        let title = UILabel()
        title.text = "Welcome to Nia"
        title.font = Fonts.ui(.sansSemibold, 30)
        title.textColor = Palette.text
        title.textAlignment = .center
        title.numberOfLines = 0
        let tagline = UILabel()
        tagline.text = "Your coding agents, from anywhere."
        tagline.font = Fonts.ui(.sans, 17)
        tagline.textColor = Palette.secondary
        tagline.textAlignment = .center
        tagline.numberOfLines = 0
        let start = UIComponents.primaryButton("Get started") { [weak self] in self?.getStarted() }
        start.accessibilityIdentifier = "sign-in"

        let top = UIStackView(arrangedSubviews: [mark, title, tagline])
        top.axis = .vertical
        top.alignment = .center
        top.spacing = 12
        top.setCustomSpacing(26, after: mark)
        for v in [top, start] {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            top.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            top.centerYAnchor.constraint(equalTo: guide.centerYAnchor, constant: -40),
            top.leadingAnchor.constraint(greaterThanOrEqualTo: guide.leadingAnchor, constant: 32),
            start.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 24),
            start.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -24),
            start.bottomAnchor.constraint(equalTo: guide.bottomAnchor, constant: -16),
        ])
    }

    private func getStarted() {
        // The look is this phone's: picked once, then straight to pairing.
        let seen = UserDefaults.standard.bool(forKey: OnboardingViewController.appearanceSeenKey)
        let onboarding = OnboardingViewController(app: app, step: seen ? .sync : .appearance)
        onboarding.modalTransitionStyle = .crossDissolve
        present(onboarding, animated: true)
    }
}
