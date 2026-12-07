import UIKit

/// Pairing, the way in for a phone that has no account
/// (`docs/plans/2026-12-02-device-pairing.md`).
///
/// Two ways, either way round: show this device's eighteen-digit **match
/// code**,
/// or type another device's. There is nobody to approve — the code is the
/// permission. Whoever types the right code is let into the group, and the
/// group's key is agreed between the two devices (X25519), so the relay never
/// holds it.
///
/// The identity and the group's key stay in the app's identity directory; the
/// platform only ever holds the enum variant.
final class PairingViewController: UIViewController {
    private let app: AppModel
    /// Called when the device is paired: the shell takes over.
    var onPaired: (() -> Void)?

    private let header = UIStackView()
    private let body = UIStackView()
    private let heading = UILabel()
    private let line = UILabel()
    private let codeLabel = UILabel()
    private let hint = UILabel()
    private let field = UITextField()
    private let errorLabel = UILabel()
    private let showButton = UIButton(type: .system)
    private let pairButton = UIButton(type: .system)
    private var poll: Timer?

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit { poll?.invalidate() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background

        heading.text = "Pair this device"
        heading.font = Fonts.ui(.sansSemibold, 28)
        heading.textColor = Palette.text
        heading.numberOfLines = 0

        line.text = "Pair with a device you already use. Your chats and agents then stay in step across your devices."
        line.font = Fonts.ui(.sans, 16)
        line.textColor = Palette.secondary
        line.numberOfLines = 0

        codeLabel.text = ""
        codeLabel.font = Fonts.ui(.monoMedium, 40)
        codeLabel.textColor = Palette.text
        codeLabel.textAlignment = .center
        codeLabel.adjustsFontSizeToFitWidth = true
        codeLabel.minimumScaleFactor = 0.5

        hint.text = ""
        hint.font = Fonts.ui(.sans, 14)
        hint.textColor = Palette.secondary
        hint.numberOfLines = 0
        hint.textAlignment = .center

        field.placeholder = "000000"
        field.font = Fonts.ui(.monoMedium, 28)
        field.textColor = Palette.text
        field.textAlignment = .center
        field.keyboardType = .numberPad
        field.borderStyle = .roundedRect
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.accessibilityIdentifier = "pairing-code"

        errorLabel.text = ""
        errorLabel.font = Fonts.ui(.sans, 14)
        errorLabel.textColor = Palette.danger
        errorLabel.numberOfLines = 0
        errorLabel.textAlignment = .center

        var show = UIButton.Configuration.filled()
        show.title = "Show a match code"
        show.baseBackgroundColor = Palette.text
        show.baseForegroundColor = Palette.background
        show.cornerStyle = .capsule
        show.contentInsets = NSDirectionalEdgeInsets(top: 15, leading: 20, bottom: 15, trailing: 20)
        show.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
            var a = a
            a.font = Fonts.ui(.sansSemibold, 17)
            return a
        }
        showButton.configuration = show
        showButton.addAction(UIAction { [weak self] _ in self?.makeCode() }, for: .touchUpInside)

        var pair = UIButton.Configuration.filled()
        pair.title = "Pair"
        pair.baseBackgroundColor = Palette.accent
        pair.baseForegroundColor = .white
        pair.cornerStyle = .capsule
        pair.contentInsets = NSDirectionalEdgeInsets(top: 15, leading: 20, bottom: 15, trailing: 20)
        pair.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
            var a = a
            a.font = Fonts.ui(.sansSemibold, 17)
            return a
        }
        pairButton.configuration = pair
        pairButton.addAction(UIAction { [weak self] _ in self?.joinCode() }, for: .touchUpInside)

        header.axis = .vertical
        header.spacing = 8
        header.addArrangedSubview(heading)
        header.addArrangedSubview(line)

        body.axis = .vertical
        body.spacing = 16
        body.alignment = .center
        body.addArrangedSubview(codeLabel)
        body.addArrangedSubview(hint)
        body.addArrangedSubview(field)
        body.addArrangedSubview(errorLabel)
        body.addArrangedSubview(showButton)
        body.addArrangedSubview(pairButton)

        let stack = UIStackView(arrangedSubviews: [header, body])
        stack.axis = .vertical
        stack.spacing = 28
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(greaterThanOrEqualTo: guide.topAnchor, constant: 32),
            stack.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 24),
            stack.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -24),
            stack.bottomAnchor.constraint(lessThanOrEqualTo: guide.bottomAnchor, constant: -24),
            body.widthAnchor.constraint(equalTo: stack.widthAnchor),
            field.widthAnchor.constraint(equalTo: stack.widthAnchor),
            showButton.widthAnchor.constraint(equalTo: stack.widthAnchor),
            pairButton.widthAnchor.constraint(equalTo: stack.widthAnchor),
        ])
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        // The other device may take its time: the group key arrives from the
        // relay, and the screen watches for it.
        poll = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            self?.collect()
        }
        collect()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        poll?.invalidate()
        poll = nil
    }

    // MARK: The two ways

    private func makeCode() {
        errorLabel.text = ""
        Task { @MainActor in
            do {
                let view = try await app.newPairingCode()
                // Eighteen digits, in rows of six: a code read aloud is said
                // in the same groups.
                let digits = Array(view.code)
                codeLabel.text = stride(from: 0, to: digits.count, by: 6)
                    .map { String(digits[$0 ..< min($0 + 6, digits.count)]) }
                    .joined(separator: " ")
                hint.text = "Type this code on the other device. It works once, for ten minutes."
                field.isHidden = true
                pairButton.isHidden = true
                showButton.configuration?.title = "Make another code"
            } catch {
                codeLabel.text = ""
                hint.text = ""
                field.isHidden = false
                pairButton.isHidden = false
                errorLabel.text = CoreMessages.message(error)
            }
        }
    }

    private func joinCode() {
        let text = (field.text ?? "").filter(\.isNumber)
        // Eighteen digits, or the six of a code minted before the change.
        guard text.count == 18 || text.count == 6 else {
            errorLabel.text = "A match code is eighteen digits."
            return
        }
        errorLabel.text = ""
        Task { @MainActor in
            do {
                let join = try await app.joinPairingCode(code: text)
                if join.needsKey {
                    hint.text = "That group already had a key; waiting for a member to hand it over…"
                }
                collect()
            } catch {
                errorLabel.text = CoreMessages.message(error)
            }
        }
    }

    /// What the relay knows: a key a member handed over, the group, and the
    /// key agreed with the device that opened it.
    private func collect() {
        Task { @MainActor in
            guard let device = await app.collectPairing(), device.paired else { return }
            poll?.invalidate()
            poll = nil
            app.startPaired()
            onPaired?()
        }
    }
}
