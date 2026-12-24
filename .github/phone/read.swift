// Reads a picture the way an iPhone does: its QR codes and its text, with the
// same Vision library that "Live Text" uses. The text is read from a copy that
// looks more like a photo of a screen: tilted, smaller and a little blurred.
import CoreImage
import Foundation
import ImageIO
import Vision

let args = CommandLine.arguments
var image = CIImage(contentsOf: URL(fileURLWithPath: args[2]))!
let out: VNRequest
switch args[1] {
case "qr":
    let r = VNDetectBarcodesRequest()
    r.symbologies = [.qr]
    out = r
default:
    let size = image.extent
    image = image
        .transformed(by: CGAffineTransform(rotationAngle: 0.03).scaledBy(x: 0.8, y: 0.8))
        .applyingGaussianBlur(sigma: 0.7)
        .composited(over: CIImage(color: CIColor(red: 0.8, green: 0.8, blue: 0.75)).cropped(to: size.insetBy(dx: -100, dy: -100)))
        .cropped(to: size.insetBy(dx: -50, dy: -50))
    let r = VNRecognizeTextRequest()
    r.recognitionLevel = .accurate
    r.recognitionLanguages = ["zh-Hans", "en-US"]
    out = r
}
let picture = CIContext().createCGImage(image, from: image.extent)!
try VNImageRequestHandler(cgImage: picture).perform([out])
for o in out.results ?? [] {
    if let b = o as? VNBarcodeObservation { print(b.payloadStringValue ?? "") }
    if let t = o as? VNRecognizedTextObservation { print(t.topCandidates(1).first?.string ?? "") }
}
