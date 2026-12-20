#import <Foundation/Foundation.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef void (*ThothAudioCallback)(
    void *ctx,
    const float *interleaved_samples,
    size_t sample_count,
    uint32_t sample_rate,
    uint32_t channels
);

typedef struct {
    void *ctx;
    ThothAudioCallback callback;
    uint32_t sample_rate;
    uint32_t channels;
} TapCallbackState;

// Captures both the default microphone (via AVAudioEngine) and global system
// audio loopback (via CoreAudio Process Taps on macOS 14.2+) until *stop_flag != 0.
// Returns 0 if at least one track started successfully, or a non-zero error code.
int thoth_macos_record_dual_tracks(
    void *mic_ctx,
    ThothAudioCallback on_mic_samples,
    void *sys_ctx,
    ThothAudioCallback on_sys_samples,
    const volatile int32_t *stop_flag
) {
    @autoreleasepool {
        BOOL mic_started = NO;
        BOOL sys_started = NO;

        // --- 1. Microphone track via AVAudioEngine ---
        AVAudioEngine *engine = [[AVAudioEngine alloc] init];
        AVAudioInputNode *inputNode = [engine inputNode];
        AVAudioFormat *inputFormat = [inputNode outputFormatForBus:0];

        if (inputNode != nil && inputFormat != nil && inputFormat.sampleRate > 0 && inputFormat.channelCount > 0) {
            uint32_t micRate = (uint32_t)inputFormat.sampleRate;
            uint32_t micChannels = (uint32_t)inputFormat.channelCount;

            [inputNode installTapOnBus:0
                            bufferSize:4096
                                format:inputFormat
                                 block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
                (void)when;
                if (buffer == nil || buffer.frameLength == 0 || buffer.floatChannelData == NULL) {
                    return;
                }
                AVAudioFrameCount frames = buffer.frameLength;
                if (micChannels == 1) {
                    on_mic_samples(mic_ctx, buffer.floatChannelData[0], (size_t)frames, micRate, 1);
                } else {
                    size_t total = (size_t)frames * (size_t)micChannels;
                    float *interleaved = (float *)malloc(total * sizeof(float));
                    if (interleaved == NULL) {
                        return;
                    }
                    for (AVAudioFrameCount f = 0; f < frames; f++) {
                        for (uint32_t ch = 0; ch < micChannels; ch++) {
                            interleaved[(size_t)f * micChannels + ch] = buffer.floatChannelData[ch][f];
                        }
                    }
                    on_mic_samples(mic_ctx, interleaved, total, micRate, micChannels);
                    free(interleaved);
                }
            }];

            NSError *engineError = nil;
            if ([engine startAndReturnError:&engineError]) {
                mic_started = YES;
            } else {
                [inputNode removeTapOnBus:0];
            }
        }

        // --- 2. System audio track via CoreAudio Process Taps (macOS 14.2+) ---
        AudioObjectID tapID = kAudioObjectUnknown;
        AudioObjectID aggregateDeviceID = kAudioObjectUnknown;
        AudioDeviceIOProcID ioProcID = NULL;
        TapCallbackState sysState = {
            .ctx = sys_ctx,
            .callback = on_sys_samples,
            .sample_rate = 48000,
            .channels = 2
        };

        if (@available(macOS 14.2, *)) {
            CATapDescription *tapDesc =
                [[CATapDescription alloc] initStereoGlobalTapButExcludeProcesses:@[]];
            tapDesc.UUID = [NSUUID UUID];
            tapDesc.muteBehavior = CATapUnmuted;

            OSStatus status = AudioHardwareCreateProcessTap(tapDesc, &tapID);
            if (status == noErr && tapID != kAudioObjectUnknown) {
                NSString *aggUID = [NSString stringWithFormat:@"com.thoth.tap.%@",
                                    [[NSUUID UUID] UUIDString]];
                NSDictionary *subTap = @{
                    @kAudioSubTapUIDKey: tapDesc.UUID.UUIDString,
                    @kAudioSubTapDriftCompensationKey: @YES,
                };
                NSDictionary *aggDesc = @{
                    @kAudioAggregateDeviceNameKey: @"Thoth System Audio Tap",
                    @kAudioAggregateDeviceUIDKey: aggUID,
                    @kAudioAggregateDeviceIsPrivateKey: @YES,
                    @kAudioAggregateDeviceTapListKey: @[subTap],
                    @kAudioAggregateDeviceTapAutoStartKey: @YES,
                };

                status = AudioHardwareCreateAggregateDevice(
                    (__bridge CFDictionaryRef)aggDesc,
                    &aggregateDeviceID
                );

                if (status == noErr && aggregateDeviceID != kAudioObjectUnknown) {
                    AudioStreamBasicDescription asbd;
                    memset(&asbd, 0, sizeof(asbd));
                    UInt32 propSize = sizeof(asbd);
                    AudioObjectPropertyAddress fmtAddr = {
                        kAudioDevicePropertyStreamFormat,
                        kAudioDevicePropertyScopeInput,
                        kAudioObjectPropertyElementMain
                    };
                    if (AudioObjectGetPropertyData(aggregateDeviceID, &fmtAddr, 0, NULL, &propSize, &asbd) == noErr
                        && asbd.mSampleRate > 0 && asbd.mChannelsPerFrame > 0) {
                        sysState.sample_rate = (uint32_t)asbd.mSampleRate;
                        sysState.channels = (uint32_t)asbd.mChannelsPerFrame;
                    }

                    TapCallbackState *statePtr = &sysState;
                    dispatch_queue_t tapQueue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
                    status = AudioDeviceCreateIOProcIDWithBlock(
                        &ioProcID,
                        aggregateDeviceID,
                        tapQueue,
                        ^(const AudioTimeStamp *inNow,
                          const AudioBufferList *inInputData,
                          const AudioTimeStamp *inInputTime,
                          AudioBufferList *outOutputData,
                          const AudioTimeStamp *inOutputTime) {
                            (void)inNow;
                            (void)inInputTime;
                            (void)outOutputData;
                            (void)inOutputTime;
                            if (inInputData == NULL || inInputData->mNumberBuffers == 0) {
                                return;
                            }
                            if (inInputData->mNumberBuffers == 1) {
                                const AudioBuffer *buf = &inInputData->mBuffers[0];
                                if (buf->mData != NULL && buf->mDataByteSize >= sizeof(float)) {
                                    size_t count = buf->mDataByteSize / sizeof(float);
                                    uint32_t ch = buf->mNumberChannels > 0 ? buf->mNumberChannels : statePtr->channels;
                                    statePtr->callback(
                                        statePtr->ctx,
                                        (const float *)buf->mData,
                                        count,
                                        statePtr->sample_rate,
                                        ch
                                    );
                                }
                            } else {
                                UInt32 nBufs = inInputData->mNumberBuffers;
                                size_t frames = inInputData->mBuffers[0].mDataByteSize / sizeof(float);
                                if (frames == 0) {
                                    return;
                                }
                                size_t total = frames * (size_t)nBufs;
                                float *interleaved = (float *)malloc(total * sizeof(float));
                                if (interleaved == NULL) {
                                    return;
                                }
                                for (size_t f = 0; f < frames; f++) {
                                    for (UInt32 b = 0; b < nBufs; b++) {
                                        const float *src = (const float *)inInputData->mBuffers[b].mData;
                                        size_t bufFrames = inInputData->mBuffers[b].mDataByteSize / sizeof(float);
                                        interleaved[f * nBufs + b] = (src != NULL && f < bufFrames) ? src[f] : 0.0f;
                                    }
                                }
                                statePtr->callback(
                                    statePtr->ctx,
                                    interleaved,
                                    total,
                                    statePtr->sample_rate,
                                    (uint32_t)nBufs
                                );
                                free(interleaved);
                            }
                        }
                    );

                    if (status == noErr && ioProcID != NULL) {
                        status = AudioDeviceStart(aggregateDeviceID, ioProcID);
                        if (status == noErr) {
                            sys_started = YES;
                        }
                    }
                }
            }
        }

        if (!mic_started && !sys_started) {
            if (ioProcID != NULL && aggregateDeviceID != kAudioObjectUnknown) {
                AudioDeviceDestroyIOProcID(aggregateDeviceID, ioProcID);
            }
            if (aggregateDeviceID != kAudioObjectUnknown) {
                AudioHardwareDestroyAggregateDevice(aggregateDeviceID);
            }
            if (@available(macOS 14.2, *)) {
                if (tapID != kAudioObjectUnknown) {
                    AudioHardwareDestroyProcessTap(tapID);
                }
            }
            return 1;
        }

        // Wait until Rust signals stop via the atomic flag.
        while (__atomic_load_n(stop_flag, __ATOMIC_SEQ_CST) == 0) {
            usleep(50000);
        }

        if (mic_started) {
            [inputNode removeTapOnBus:0];
            [engine stop];
        }
        if (ioProcID != NULL && aggregateDeviceID != kAudioObjectUnknown) {
            AudioDeviceStop(aggregateDeviceID, ioProcID);
            AudioDeviceDestroyIOProcID(aggregateDeviceID, ioProcID);
        }
        if (aggregateDeviceID != kAudioObjectUnknown) {
            AudioHardwareDestroyAggregateDevice(aggregateDeviceID);
        }
        if (@available(macOS 14.2, *)) {
            if (tapID != kAudioObjectUnknown) {
                AudioHardwareDestroyProcessTap(tapID);
            }
        }

        return 0;
    }
}
