// On-device scene classification with Apple's Vision framework.
//   lumen-vision <image> <work-dir>
// Prints one JSON object with the scene labels and saves an upright working copy of the photo as
// <work-dir>/work.jpg for the face models. Nothing leaves the Mac.
import Foundation
import Vision
import ImageIO
import CoreGraphics
import UniformTypeIdentifiers

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(1)
}

let args = CommandLine.arguments
guard args.count == 3 else { fail("usage: lumen-vision image work-dir") }
let cropDir = URL(fileURLWithPath: args[2], isDirectory: true)

// Decode with the camera rotation applied, capped at 1600 px (also reads HEIC and RAW).
guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: args[1]) as CFURL, nil) else { fail("cannot open image") }
let decodeOptions: [CFString: Any] = [
    kCGImageSourceCreateThumbnailFromImageAlways: true,
    kCGImageSourceCreateThumbnailWithTransform: true,
    kCGImageSourceThumbnailMaxPixelSize: 1600,
    kCGImageSourceShouldCacheImmediately: true,
]
guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, decodeOptions as CFDictionary) else { fail("cannot decode image") }
let width = CGFloat(image.width), height = CGFloat(image.height)

func perform(_ requests: [VNRequest], on cg: CGImage) throws {
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    do { try handler.perform(requests) }
    catch {
        // Virtual machines without a GPU/Neural Engine need the CPU path.
        for r in requests { r.usesCPUOnly = true }
        try VNImageRequestHandler(cgImage: cg, options: [:]).perform(requests)
    }
}

let classify = VNClassifyImageRequest()
do { try perform([classify], on: image) } catch { fail("vision failed: \(error)") }

var labels: [[String: Any]] = []
for o in (classify.results ?? []).sorted(by: { $0.confidence > $1.confidence }) where o.confidence >= 0.2 {
    labels.append(["name": o.identifier, "confidence": Double(o.confidence)])
    if labels.count == 20 { break }
}

func writeJPEG(_ cg: CGImage, to url: URL) -> Bool {
    guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil) else { return false }
    CGImageDestinationAddImage(dest, cg, [kCGImageDestinationLossyCompressionQuality: 0.85] as CFDictionary)
    return CGImageDestinationFinalize(dest)
}

// Save the upright, downscaled picture so the face models (which run in Rust) see exactly what Vision saw.
try? FileManager.default.createDirectory(at: cropDir, withIntermediateDirectories: true)
let workFile = cropDir.appendingPathComponent("work.jpg")
let saved = writeJPEG(image, to: workFile)

let output: [String: Any] = ["labels": labels, "image": saved ? workFile.lastPathComponent : NSNull(), "width": Int(width), "height": Int(height)]
guard let data = try? JSONSerialization.data(withJSONObject: output) else { fail("cannot encode result") }
FileHandle.standardOutput.write(data)
