// Smaller copies of videos with the iPhone's own decoder and encoder. The Rust
// core plans size and bitrates (rust/src/media/shrink) and calls
// `shard_shrinker`; this does what FFmpeg does on a computer.

import AVFoundation
import UIKit

/// From Rust: a question and its argument as JSON; the answer as JSON, with
/// "error" when it went wrong. Never called on the main thread.
@_cdecl("shard_shrinker")
public func shardShrinker(_ what: UnsafePointer<CChar>, _ argument: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>? {
    var answer: [String: Any]
    do {
        answer = try Shrinker.answer(String(cString: what), try JSONDecoder().decode(Shrinker.Ask.self, from: Data(String(cString: argument).utf8)))
    } catch let problem as Shrinker.Problem {
        answer = ["error": problem.text]
    } catch {
        NSLog("Shrinking: %@", "\(error)")
        answer = ["error": "This phone couldn't do it: \(error.localizedDescription)"]
    }
    let data = (try? JSONSerialization.data(withJSONObject: answer)) ?? Data("{\"error\":\"\"}".utf8)
    return strdup(String(decoding: data, as: UTF8.self))
}

enum Shrinker {
    /// Something to tell the person as it is.
    struct Problem: Error {
        var text: String
        init(_ text: String) { self.text = text }
    }

    struct Ask: Decodable {
        var id: String?
        var input: String?
        var output: String?
        var at: Double?
        var copy: Bool?
        var codec: String?
        var width: Int?
        var height: Int?
        var fps: Double?
        var start: Double?
        var duration: Double?
        var cut: Bool?
        var video_bps: Double?
        var audio_bps: Double?
    }

    /// Shared between Rust's threads and AVFoundation's.
    private final class Shared {
        private let lock = NSLock()
        private var part = 0.0, stopped = "", away = false
        func on<T>(_ use: (inout Double, inout String, inout Bool) -> T) -> T {
            lock.lock()
            defer { lock.unlock() }
            return use(&part, &stopped, &away)
        }
    }

    private static let shared = Shared()
    private static let one = NSLock()

    /// iOS takes the video chip away from an app nobody sees.
    static func wentToBackground() { shared.on { _, _, away in away = true } }

    static func answer(_ what: String, _ a: Ask) throws -> [String: Any] {
        switch what {
        case "codecs": return ["codecs": codecs()]
        case "facts": return try facts(a)
        case "picture": try picture(a)
        case "encode": try encode(a)
        case "progress": return ["part": shared.on { part, _, _ in part }]
        case "cancel": shared.on { _, stopped, _ in stopped = a.id ?? "" }
        default: throw Problem("Unknown")
        }
        return [:]
    }

    /// Rust waits on a thread of its own for an answer.
    private static func wait<T>(_ work: @escaping () async throws -> T) throws -> T {
        let done = DispatchSemaphore(value: 0)
        var result: Result<T, Error>?
        Task.detached {
            do { result = .success(try await work()) } catch { result = .failure(error) }
            done.signal()
        }
        done.wait()
        return try result!.get()
    }

    private static func codecs() -> [String] {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("codecs.mp4")
        guard let writer = try? AVAssetWriter(url: file, fileType: .mp4) else { return ["h264"] }
        return ["h264", "h265"].filter { writer.canApply(outputSettings: settings(Ask(codec: $0, width: 1280, height: 720, fps: 30, video_bps: 1e6)), forMediaType: .video) }
    }

    // --- facts ---

    private struct Film {
        var asset: AVURLAsset
        var video: AVAssetTrack
        var audio: AVAssetTrack?
        /// a second name of the file, which AVFoundation needs to tell its kind
        var named: URL
        func close() { try? FileManager.default.removeItem(at: named) }
    }

    private static func open(_ a: Ask) throws -> Film {
        let input = URL(fileURLWithPath: a.input ?? "")
        let named = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".mov")
        do { try FileManager.default.linkItem(at: input, to: named) } catch { try FileManager.default.createSymbolicLink(at: named, withDestinationURL: input) }
        do {
            // nothing outside the file: a movie can name others
            let asset = AVURLAsset(url: named, options: [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue])
            let (videos, audios) = try wait { (try await asset.loadTracks(withMediaType: .video), try await asset.loadTracks(withMediaType: .audio)) }
            guard let video = videos.first else { throw Problem("There is no video in this file.") }
            return Film(asset: asset, video: video, audio: audios.first, named: named)
        } catch {
            try? FileManager.default.removeItem(at: named)
            if error is Problem { throw error }
            throw Problem("This phone can't read this kind of video. A computer with SharD may.")
        }
    }

    /// The names FFmpeg uses, which the core knows.
    private static func codecName(_ f: CMFormatDescription?) -> String {
        guard let f else { return "" }
        switch CMFormatDescriptionGetMediaSubType(f) {
        case kCMVideoCodecType_H264: return "h264"
        case kCMVideoCodecType_HEVC, kCMVideoCodecType_DolbyVisionHEVC, kCMVideoCodecType_HEVCWithAlpha: return "hevc"
        case kCMVideoCodecType_AV1: return "av1"
        case kCMVideoCodecType_VP9: return "vp9"
        case kAudioFormatMPEG4AAC, kAudioFormatMPEG4AAC_HE, kAudioFormatMPEG4AAC_HE_V2: return "aac"
        case kAudioFormatMPEGLayer3: return "mp3"
        case let other: return String(other)
        }
    }

    private static func facts(_ a: Ask) throws -> [String: Any] {
        let film = try open(a)
        defer { film.close() }
        return try wait {
            let v = film.video
            let (size, turn) = try await v.load(.naturalSize, .preferredTransform)
            let (fps, bps) = try await v.load(.nominalFrameRate, .estimatedDataRate)
            let (formats, kinds) = try await v.load(.formatDescriptions, .mediaCharacteristics)
            guard try await v.load(.isDecodable) else { throw Problem("This phone can't play this kind of video. A computer with SharD may.") }
            let box = CGRect(origin: .zero, size: size).applying(turn)
            let bits = formats.first.flatMap { CMFormatDescriptionGetExtension($0, extensionKey: kCMFormatDescriptionExtension_BitsPerComponent) as? Int } ?? 8
            var out: [String: Any] = [
                "duration": try await film.asset.load(.duration).seconds, "width": Double(abs(box.width)), "height": Double(abs(box.height)),
                "fps": Double(fps), "video_bps": Double(bps), "codec": codecName(formats.first), "hdr": kinds.contains(.containsHDRVideo), "simple": bits == 8,
            ]
            if let sound = film.audio {
                let (formats, bps) = try await sound.load(.formatDescriptions, .estimatedDataRate)
                out["audio"] = ["codec": codecName(formats.first), "bps": Double(bps)] as [String: Any]
            }
            // JSON has no word for "not a number"
            return out.filter { !(($0.value as? Double).map { !$0.isFinite } ?? false) }
        }
    }

    private static func picture(_ a: Ask) throws {
        let film = try open(a)
        defer { film.close() }
        let maker = AVAssetImageGenerator(asset: film.asset)
        maker.appliesPreferredTrackTransform = true
        maker.maximumSize = CGSize(width: 240, height: 0)
        let image = try wait { try await maker.image(at: CMTime(seconds: a.at ?? 0, preferredTimescale: 600)).image }
        try UIImage(cgImage: image).jpegData(compressionQuality: 0.8)?.write(to: URL(fileURLWithPath: a.output ?? ""))
    }

    // --- the smaller copy ---

    private static func encode(_ a: Ask) throws {
        // one at a time; a stopped one that is still on its way out is waited for
        one.lock()
        defer { one.unlock() }
        let film = try open(a)
        Main.stayAwake(for: true)
        defer {
            Main.stayAwake(for: false)
            film.close()
        }
        while true {
            shared.on { part, _, away in
                part = 0
                away = false
            }
            do {
                return try once(a, film)
            } catch {
                try? FileManager.default.removeItem(atPath: a.output ?? "")
                if stopped(a) { throw Problem("Stopped") }
                guard shared.on({ _, _, away in away }) else { throw error }
                // iOS stopped it while another app was in front: from the start once SharD is back
                while !DispatchQueue.main.sync(execute: { MainActor.assumeIsolated { UIApplication.shared.applicationState == .active } }) {
                    if stopped(a) { throw Problem("Stopped") }
                    Thread.sleep(forTimeInterval: 0.5)
                }
            }
        }
    }

    private static func stopped(_ a: Ask) -> Bool { shared.on { _, stopped, _ in stopped == a.id } }

    private static func settings(_ a: Ask) -> [String: Any] {
        let h265 = a.codec == "h265"
        var how: [String: Any] = [
            AVVideoAverageBitRateKey: Int(a.video_bps ?? 1e6),
            AVVideoExpectedSourceFrameRateKey: Int((a.fps ?? 30).rounded()),
            AVVideoMaxKeyFrameIntervalDurationKey: 4,
        ]
        if !h265 { how[AVVideoProfileLevelKey] = AVVideoProfileLevelH264HighAutoLevel }
        return [
            AVVideoCodecKey: h265 ? AVVideoCodecType.hevc : AVVideoCodecType.h264,
            AVVideoWidthKey: a.width ?? 0, AVVideoHeightKey: a.height ?? 0,
            AVVideoColorPropertiesKey: [
                AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2,
                AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
                AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_709_2,
            ],
            AVVideoCompressionPropertiesKey: how,
        ]
    }

    /// The picture upright, at its new size and rate, in a normal screen's colors.
    private static func composition(_ a: Ask, _ film: Film) throws -> AVVideoComposition {
        let (size, turn, rate, length) = try wait {
            let (size, turn) = try await film.video.load(.naturalSize, .preferredTransform)
            return (size, turn, try await film.video.load(.nominalFrameRate), try await film.asset.load(.duration))
        }
        let c = AVMutableVideoComposition()
        c.renderSize = CGSize(width: a.width ?? 0, height: a.height ?? 0)
        let fps = a.fps ?? 30
        c.frameDuration = CMTime(seconds: 1 / fps, preferredTimescale: 60_000)
        if fps >= Double(rate) - 0.01 { c.sourceTrackIDForFrameTiming = film.video.trackID }
        c.colorPrimaries = AVVideoColorPrimaries_ITU_R_709_2
        c.colorTransferFunction = AVVideoTransferFunction_ITU_R_709_2
        c.colorYCbCrMatrix = AVVideoYCbCrMatrix_ITU_R_709_2
        let box = CGRect(origin: .zero, size: size).applying(turn)
        let layer = AVMutableVideoCompositionLayerInstruction(assetTrack: film.video)
        layer.setTransform(
            turn.concatenating(CGAffineTransform(translationX: -box.minX, y: -box.minY))
                .concatenating(CGAffineTransform(scaleX: c.renderSize.width / box.width, y: c.renderSize.height / box.height)), at: .zero)
        let all = AVMutableVideoCompositionInstruction()
        all.timeRange = CMTimeRange(start: .zero, duration: length + CMTime(seconds: 1, preferredTimescale: 600))
        all.layerInstructions = [layer]
        c.instructions = [all]
        return c
    }

    /// The sound's way: as it is when it is small enough, or as AAC at a rate Apple's encoder has.
    private static func sound(_ a: Ask, _ track: AVAssetTrack, _ writer: AVAssetWriter) throws -> (AVAssetReaderOutput, AVAssetWriterInput)? {
        let wanted = a.audio_bps ?? 0
        guard wanted > 0 else { return nil }
        let (formats, bps) = try wait { try await track.load(.formatDescriptions, .estimatedDataRate) }
        if a.copy == true || (codecName(formats.first) == "aac" && Double(bps) <= wanted * 1.1) {
            return (AVAssetReaderTrackOutput(track: track, outputSettings: nil), AVAssetWriterInput(mediaType: .audio, outputSettings: nil, sourceFormatHint: formats.first))
        }
        let (rate, channels) = (wanted < 40_000 ? 24_000.0 : 48_000.0, wanted < 48_000 ? 1 : 2)
        let plain: [String: Any] = [AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: rate, AVNumberOfChannelsKey: channels, AVLinearPCMBitDepthKey: 16, AVLinearPCMIsFloatKey: false, AVLinearPCMIsBigEndianKey: false, AVLinearPCMIsNonInterleaved: false]
        var small: [String: Any] = [AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: rate, AVNumberOfChannelsKey: channels]
        if let from = AVAudioFormat(settings: plain), let to = AVAudioFormat(settings: small), let rates = AVAudioConverter(from: from, to: to)?.applicableEncodeBitRates?.map(\.doubleValue), let least = rates.min() {
            small[AVEncoderBitRateKey] = Int(rates.filter { $0 <= wanted }.max() ?? least)
        }
        guard writer.canApply(outputSettings: small, forMediaType: .audio) else { throw Problem("This phone can't make the sound. Turn the sound off to go on.") }
        return (AVAssetReaderAudioMixOutput(audioTracks: [track], audioSettings: plain), AVAssetWriterInput(mediaType: .audio, outputSettings: small))
    }

    private static func once(_ a: Ask, _ film: Film) throws {
        let reader = try AVAssetReader(asset: film.asset)
        let from = CMTime(seconds: a.cut == true ? a.start ?? 0 : 0, preferredTimescale: 60_000)
        let length = max(0.001, a.duration ?? 0)
        if a.cut == true { reader.timeRange = CMTimeRange(start: from, duration: CMTime(seconds: length, preferredTimescale: 60_000)) }
        // the try before this one; the writer doesn't replace a file
        try? FileManager.default.removeItem(atPath: a.output ?? "")
        let writer = try AVAssetWriter(url: URL(fileURLWithPath: a.output ?? ""), fileType: .mp4)
        writer.shouldOptimizeForNetworkUse = true

        var ways: [(AVAssetReaderOutput, AVAssetWriterInput)] = []
        if a.copy == true {
            // the same picture in a new file, which leaves out where and when it was filmed
            let (formats, turn) = try wait { try await film.video.load(.formatDescriptions, .preferredTransform) }
            let input = AVAssetWriterInput(mediaType: .video, outputSettings: nil, sourceFormatHint: formats.first)
            input.transform = turn
            ways.append((AVAssetReaderTrackOutput(track: film.video, outputSettings: nil), input))
        } else {
            let output = AVAssetReaderVideoCompositionOutput(videoTracks: [film.video], videoSettings: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange])
            output.videoComposition = try composition(a, film)
            guard writer.canApply(outputSettings: settings(a), forMediaType: .video) else { throw Problem("This phone can't make a video of this size. Choose a smaller picture.") }
            ways.append((output, AVAssetWriterInput(mediaType: .video, outputSettings: settings(a))))
        }
        if let track = film.audio, let way = try sound(a, track, writer) { ways.append(way) }
        for (output, input) in ways {
            output.alwaysCopiesSampleData = false
            input.expectsMediaDataInRealTime = false
            guard reader.canAdd(output), writer.canAdd(input) else { throw Problem("This phone can't shrink this kind of video. A computer with SharD may.") }
            reader.add(output)
            writer.add(input)
        }
        guard reader.startReading() else { throw reader.error ?? Problem("This phone can't read this video.") }
        guard writer.startWriting() else {
            reader.cancelReading()
            throw writer.error ?? Problem("This phone couldn't write the smaller copy.")
        }
        writer.startSession(atSourceTime: from)

        let queue = DispatchQueue(label: "shard-shrink", qos: .userInitiated)
        let all = DispatchGroup()
        var over = false // used on the queue only
        for (n, (output, input)) in ways.enumerated() {
            all.enter()
            var finished = false
            input.requestMediaDataWhenReady(on: queue) {
                while !over, !finished, input.isReadyForMoreMediaData {
                    if let sample = output.copyNextSampleBuffer(), input.append(sample) {
                        let at = CMSampleBufferGetPresentationTimeStamp(sample).seconds - from.seconds
                        if n == 0, at.isFinite { shared.on { part, _, _ in part = max(part, min(1, at / length)) } }
                    } else {
                        finished = true
                        if writer.status == .writing { input.markAsFinished() }
                        all.leave()
                    }
                }
            }
        }
        var (last, since) = (-1.0, Date())
        while all.wait(timeout: .now() + 0.3) == .timedOut {
            let now = shared.on { part, _, _ in part }
            if now != last { (last, since) = (now, Date()) }
            let stuck = Date().timeIntervalSince(since) > 45
            if stopped(a) || stuck || reader.status == .failed || writer.status == .failed {
                reader.cancelReading()
                queue.sync { over = true }
                let why = reader.error ?? writer.error
                if writer.status == .writing { writer.cancelWriting() }
                throw why ?? Problem(stuck ? "This phone's video encoder stopped answering. Try again, or choose a smaller picture." : "Stopped")
            }
        }
        guard reader.status == .completed, writer.status == .writing else {
            let why = reader.error ?? writer.error
            reader.cancelReading()
            if writer.status == .writing { writer.cancelWriting() }
            throw why ?? Problem("This phone couldn't read all of the video.")
        }
        let written = DispatchSemaphore(value: 0)
        writer.finishWriting { written.signal() }
        written.wait()
        guard writer.status == .completed else { throw writer.error ?? Problem("This phone couldn't write the smaller copy.") }
    }
}
