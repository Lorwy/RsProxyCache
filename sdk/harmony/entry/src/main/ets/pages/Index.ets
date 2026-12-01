import { common } from '@kit.AbilityKit';
import { Acceptance } from '../acceptance/Acceptance';

@Entry
@Component
struct Index {
  @StorageLink('rpcStatus') status: string = 'starting';
  private surfaceController: XComponentController = new XComponentController();

  build() {
    Column() {
      XComponent({ id: 'rpc_surface', type: 'surface', controller: this.surfaceController })
        .onLoad(() => {
          const surfaceId = this.surfaceController.getXComponentSurfaceId();
          Acceptance.run(getContext(this) as common.UIAbilityContext, surfaceId);
        })
        .width('100%')
        .height('60%')
      Text(this.status)
        .fontSize(14)
        .margin(8)
    }
    .width('100%')
    .height('100%')
  }
}