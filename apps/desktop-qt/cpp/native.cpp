#include "native.h"

#include <QtQml/qqml.h>

namespace ros2studio {

void registerNativeTypes()
{
    // C++ Components (ImageView, SceneView, MapView, Chart, ...) are registered here, e.g.
    // qmlRegisterType<ImageView>("Ros2Studio.Native", 1, 0, "ImageView");
}

} // namespace ros2studio
