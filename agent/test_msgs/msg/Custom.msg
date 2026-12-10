# A type the Agent is not built with (task P2-03): nested types of this package and of
# others, arrays of every kind, bounded strings, constants and defaults.
uint8 MODE_IDLE=0
uint8 MODE_RUN=1 # trailing comment
string LABEL="custom"

std_msgs/Header header
uint8 mode
Item[] items
Item[<=3] bounded_items
geometry_msgs/Point32[2] corners
string<=16 name "unnamed"
float64[] values
