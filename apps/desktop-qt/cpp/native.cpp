#include "native.h"

#include <QtCore/QCoreApplication>
#include <QtCore/QMetaObject>
#include <QtQml/qqml.h>

#include <memory>

#include "ros2studio_desktop/src/native.cxxqt.h"

namespace ros2studio {

void registerNativeTypes()
{
    // C++ Components (ImageView, SceneView, MapView, Chart, ...) are registered here, e.g.
    // qmlRegisterType<ImageView>("Ros2Studio.Native", 1, 0, "ImageView");
}

void postToUiThread(rust::Box<UiTask> task)
{
    QCoreApplication *app = QCoreApplication::instance();
    if (app == nullptr) {
        return; // `task` is dropped here.
    }
    // The functor must be copyable: the task is shared, moved out when it runs. A task
    // still queued when the application quits is dropped with the functor, not run.
    auto shared = std::make_shared<rust::Box<UiTask>>(std::move(task));
    QMetaObject::invokeMethod(
        app, [shared]() { runUiTask(std::move(*shared)); }, Qt::QueuedConnection);
}

} // namespace ros2studio
