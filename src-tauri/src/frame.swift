// Renders one frame of a video to a PNG with AVFoundation, the engine Photos itself uses.
// Handles iPhone HEVC/Dolby Vision .MOV files and applies the rotation flag.
// Usage: lumen-frame <video> <output.png>
import AVFoundation
import AppKit

let args = CommandLine.arguments
guard args.count == 3 else { FileHandle.standardError.write("usage: lumen-frame in out\n".data(using: .utf8)!); exit(2) }
let asset = AVURLAsset(url: URL(fileURLWithPath: args[1]))
let seconds = CMTimeGetSeconds(asset.duration)
let generator = AVAssetImageGenerator(asset: asset)
generator.appliesPreferredTrackTransform = true
generator.maximumSize = CGSize(width: 960, height: 960)
generator.requestedTimeToleranceBefore = .positiveInfinity
generator.requestedTimeToleranceAfter = .positiveInfinity
let at = seconds.isFinite && seconds > 0 ? min(1.0, seconds / 2.0) : 0.0
for t in [at, 0.0] {
    if let frame = try? generator.copyCGImage(at: CMTime(seconds: t, preferredTimescale: 600), actualTime: nil),
       let png = NSBitmapImageRep(cgImage: frame).representation(using: .png, properties: [:]) {
        do { try png.write(to: URL(fileURLWithPath: args[2])); exit(0) } catch { }
    }
}
FileHandle.standardError.write("no frame could be read\n".data(using: .utf8)!)
exit(1)
