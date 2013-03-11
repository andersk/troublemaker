define troublemaker_export
export TROUBLEMAKER_$(MAKELEVEL)_$(troublemaker_var)=$$($(troublemaker_var))

endef
$(eval $(foreach troublemaker_var,CURDIR MAKEFILE_LIST MAKECMDGOALS MAKE_RESTARTS @ ^ |,$(troublemaker_export)))
