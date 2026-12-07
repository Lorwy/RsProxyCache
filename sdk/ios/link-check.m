#import <Foundation/Foundation.h>
#import "RsProxyCache-Swift.h"

int main(void) {
    @autoreleasepool {
        RsProxyCacheClient *client = RsProxyCacheClient.shared;
        NSError *error = nil;
        if (![client startWithDirectory:@"/tmp/rpc" capacityBytes:1024
                            originHosts:@[@"example.com"] originHeaders:nil
                             cacheScope:nil error:&error]) return 1;
        if (![client setEventListener:^(NSString *json) {} callbackQueue:nil error:&error]) return 1;
        if (![client setLogListenerWithMinimumLevel:RsProxyCacheLogLevelWarn callbackQueue:nil
                                           listener:^(NSString *json) {} error:&error]) return 1;
        (void)[client playbackUrlForSource:@"https://example.com/video.mp4"];
        (void)[client cacheStatusForSource:@"https://example.com/video.mp4"];
        [client clearLogListenerWithCompletion:nil];
        [client clearEventListenerWithCompletion:nil];
        [client close];
    }
    return 0;
}
