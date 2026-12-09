import Foundation
import UIKit

/// The name this device goes by, as the platform knows it: the phone's
/// model ("iPhone 15 Pro"), not the name its owner gave it.
///
/// iOS has no API for a device's marketing name — only a hardware
/// identifier ("iPhone15,2"). The table below turns the identifiers it knows
/// into the names people use; anything else keeps the identifier, which
/// still says more than "device".
enum DeviceModel {
    /// This device's model name.
    static var name: String {
        guard let identifier else { return UIDevice.current.model }
        return marketing[identifier] ?? identifier
    }

    /// The hardware identifier ("iPhone15,2"), or nothing when the platform
    /// does not give one — a simulator reports its host ("arm64"), which is
    /// not a model.
    private static var identifier: String? {
        var systemInfo = utsname()
        guard uname(&systemInfo) == 0 else { return nil }
        let machine = withUnsafePointer(to: &systemInfo.machine) { pointer in
            pointer.withMemoryRebound(to: CChar.self, capacity: 1) { String(cString: $0) }
        }
        // A family and a generation ("iPhone15,2", "iPad13,1"). Anything else
        // is a simulator's host, and the device's kind is the honest answer.
        guard machine.contains(","), machine.hasPrefix("iPhone") || machine.hasPrefix("iPad") else {
            return nil
        }
        return machine
    }

    /// The identifiers iOS knows, and the names they go by.
    ///
    /// Only the iPhones: the iPads' identifiers carry their generation in a
    /// way this does not map, so an iPad keeps its identifier rather than
    /// being given a name that may be the wrong one.
    private static let marketing: [String: String] = [
        "iPhone8,1": "iPhone 6",
        "iPhone8,2": "iPhone 6 Plus",
        "iPhone8,4": "iPhone SE",
        "iPhone9,1": "iPhone 7",
        "iPhone9,2": "iPhone 7",
        "iPhone9,3": "iPhone 7 Plus",
        "iPhone9,4": "iPhone 7 Plus",
        "iPhone10,1": "iPhone 8",
        "iPhone10,2": "iPhone 8 Plus",
        "iPhone10,3": "iPhone X",
        "iPhone10,4": "iPhone 8",
        "iPhone10,5": "iPhone 8 Plus",
        "iPhone10,6": "iPhone X",
        "iPhone11,2": "iPhone XS",
        "iPhone11,4": "iPhone XS Max",
        "iPhone11,6": "iPhone XS Max",
        "iPhone11,8": "iPhone XR",
        "iPhone12,1": "iPhone 11",
        "iPhone12,3": "iPhone 11 Pro",
        "iPhone12,5": "iPhone 11 Pro Max",
        "iPhone12,8": "iPhone SE (2nd generation)",
        "iPhone13,1": "iPhone 12 mini",
        "iPhone13,2": "iPhone 12",
        "iPhone13,3": "iPhone 12 Pro",
        "iPhone13,4": "iPhone 12 Pro Max",
        "iPhone14,2": "iPhone 13 Pro",
        "iPhone14,3": "iPhone 13 Pro Max",
        "iPhone14,4": "iPhone 13 mini",
        "iPhone14,5": "iPhone 13",
        "iPhone14,6": "iPhone SE (3rd generation)",
        "iPhone14,7": "iPhone 14",
        "iPhone14,8": "iPhone 14 Plus",
        "iPhone15,2": "iPhone 14 Pro",
        "iPhone15,3": "iPhone 14 Pro Max",
        "iPhone15,4": "iPhone 15",
        "iPhone15,5": "iPhone 15 Plus",
        "iPhone16,1": "iPhone 15 Pro",
        "iPhone16,2": "iPhone 15 Pro Max",
        "iPhone17,1": "iPhone 16 Pro",
        "iPhone17,2": "iPhone 16 Pro Max",
        "iPhone17,3": "iPhone 16",
        "iPhone17,4": "iPhone 16 Plus",
        "iPhone17,5": "iPhone 16e",
    ]
}
