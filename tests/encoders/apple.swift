// Apple純正のエンコーダーで、動く模様のProResを作る。
// 使い方: apple <出力するフォルダ>
import AVFoundation

let folder = URL(fileURLWithPath: CommandLine.arguments[1])

func make(_ name: String, _ codec: AVVideoCodecType, _ width: Int, _ height: Int, frames: Int) async throws {
    let url = folder.appendingPathComponent(name + ".mov")
    let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
    let input = AVAssetWriterInput(
        mediaType: .video,
        outputSettings: [AVVideoCodecKey: codec, AVVideoWidthKey: width, AVVideoHeightKey: height])
    let adaptor = AVAssetWriterInputPixelBufferAdaptor(
        assetWriterInput: input,
        sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width,
            kCVPixelBufferHeightKey as String: height,
        ])
    writer.add(input)
    guard writer.startWriting() else { throw writer.error! }
    writer.startSession(atSourceTime: .zero)
    var random = UInt32(1)
    for t in 0..<frames {
        while !input.isReadyForMoreMediaData { try await Task.sleep(nanoseconds: 5_000_000) }
        var buffer: CVPixelBuffer?
        CVPixelBufferPoolCreatePixelBuffer(nil, adaptor.pixelBufferPool!, &buffer)
        let b = buffer!
        CVPixelBufferLockBaseAddress(b, [])
        let row = CVPixelBufferGetBytesPerRow(b)
        let p = CVPixelBufferGetBaseAddress(b)!.assumingMemoryBound(to: UInt8.self)
        for y in 0..<height {
            for x in 0..<width {
                // なだらかな模様に、動く四角とノイズを重ねる
                random = random &* 1_664_525 &+ 1_013_904_223
                let noise = Int(random >> 28)
                let inside = abs(x - (t * 7) % width) < 60 && abs(y - height / 2) < 60
                let q = p + y * row + x * 4
                q[0] = UInt8(clamping: x * 200 / width + noise)
                q[1] = UInt8(clamping: inside ? 230 : y * 200 / height + noise)
                q[2] = UInt8(clamping: ((x + y + t * 3) / 8 % 2) * 90 + 60 + noise)
                q[3] = UInt8(clamping: 255 - x * 255 / width)
            }
        }
        CVPixelBufferUnlockBaseAddress(b, [])
        guard adaptor.append(b, withPresentationTime: CMTime(value: CMTimeValue(t), timescale: 30)) else {
            throw writer.error!
        }
    }
    input.markAsFinished()
    await writer.finishWriting()
    guard writer.status == .completed else { throw writer.error! }
    print("作成:", name)
}

let kinds: [(String, AVVideoCodecType)] = [
    ("proxy", .proRes422Proxy), ("lt", .proRes422LT), ("422", .proRes422), ("hq", .proRes422HQ), ("4444", .proRes4444),
]
for (name, codec) in kinds {
    try await make(name, codec, 640, 360, frames: 20)
}
try await make("odd", .proRes422HQ, 642, 358, frames: 5)
try await make("hd-large", .proRes422HQ, 1920, 1080, frames: 60)
