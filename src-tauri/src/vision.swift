// On-device image understanding with Apple's Vision framework.
//   lumen-vision <image> <face-crop-dir>
// Prints one JSON object: scene labels, plus every usable face with a similarity vector and a crop
// saved as <face-crop-dir>/face-<n>.jpg. Nothing leaves the Mac.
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
guard args.count == 3 else { fail("usage: lumen-vision image crop-dir") }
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
let faceRects = VNDetectFaceRectanglesRequest()
do { try perform([classify, faceRects], on: image) } catch { fail("vision failed: \(error)") }

var labels: [[String: Any]] = []
for o in (classify.results ?? []).sorted(by: { $0.confidence > $1.confidence }) where o.confidence >= 0.2 {
    labels.append(["name": o.identifier, "confidence": Double(o.confidence)])
    if labels.count == 20 { break }
}

func scaled(_ cg: CGImage, maxSide: CGFloat) -> CGImage {
    let s = min(1, maxSide / CGFloat(max(cg.width, cg.height)))
    let w = max(1, Int(CGFloat(cg.width) * s)), h = max(1, Int(CGFloat(cg.height) * s))
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return cg }
    ctx.interpolationQuality = .high
    ctx.draw(cg, in: CGRect(x: 0, y: 0, width: w, height: h))
    return ctx.makeImage() ?? cg
}

func writeJPEG(_ cg: CGImage, to url: URL) -> Bool {
    guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil) else { return false }
    CGImageDestinationAddImage(dest, cg, [kCGImageDestinationLossyCompressionQuality: 0.85] as CFDictionary)
    return CGImageDestinationFinalize(dest)
}

var faces: [[String: Any]] = []
try? FileManager.default.createDirectory(at: cropDir, withIntermediateDirectories: true)
let observations = (faceRects.results ?? []).sorted { $0.boundingBox.width * $0.boundingBox.height > $1.boundingBox.width * $1.boundingBox.height }
for face in observations.prefix(20) {
    let box = face.boundingBox // normalised, origin bottom-left
    let pixelW = box.width * width, pixelH = box.height * height
    if min(pixelW, pixelH) < 48 { continue } // too small to tell people apart
    // A little context around the face, in top-left pixel coordinates.
    let margin: CGFloat = 0.25
    let cx = box.midX * width, cy = (1 - box.midY) * height
    let side = max(pixelW, pixelH) * (1 + margin * 2)
    let rect = CGRect(x: cx - side / 2, y: cy - side / 2, width: side, height: side).intersection(CGRect(x: 0, y: 0, width: width, height: height))
    guard let crop = image.cropping(to: rect.integral) else { continue }

    let quality = VNDetectFaceCaptureQualityRequest()
    quality.inputFaceObservations = [face]
    try? perform([quality], on: image)
    let q = Double(quality.results?.first?.faceCaptureQuality ?? 0)

    let fingerprint = VNGenerateImageFeaturePrintRequest()
    fingerprint.imageCropAndScaleOption = .scaleFill
    do { try perform([fingerprint], on: scaled(crop, maxSide: 256)) } catch { continue }
    guard let fp = fingerprint.results?.first, fp.elementType == .float else { continue }
    var vector = [Float](repeating: 0, count: fp.elementCount)
    _ = vector.withUnsafeMutableBytes { fp.data.copyBytes(to: $0) }
    let norm = max(1e-9, sqrt(vector.reduce(0) { $0 + $1 * $1 }))
    vector = vector.map { $0 / norm }

    let index = faces.count
    let file = cropDir.appendingPathComponent("face-\(index).jpg")
    guard writeJPEG(scaled(crop, maxSide: 192), to: file) else { continue }
    faces.append([
        "x": Double(box.minX), "y": Double(1 - box.maxY), "w": Double(box.width), "h": Double(box.height),
        "quality": q, "embedding": vector.withUnsafeBufferPointer { Data(buffer: $0) }.base64EncodedString(),
        "crop": file.lastPathComponent,
    ])
}

let output: [String: Any] = ["labels": labels, "faces": faces, "width": Int(width), "height": Int(height)]
guard let data = try? JSONSerialization.data(withJSONObject: output) else { fail("cannot encode result") }
FileHandle.standardOutput.write(data)
